// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects that read a pixel's surroundings (blur, sharpen, bloom, shadow): the passes that
//! draw them into textures of the picture's own, and how large those are.
//!
//! The picture is worked on at its own pixels, or at the nearest halving of them that is no
//! smaller than where it lands (one too large for that, at just the size it lands on, or the largest
//! there is room for), with room around it for what an effect spills past its edge. A
//! wide kernel is run on a halved copy, so no pass reads more than a bounded number of texels
//! whatever the radius: the copy is brought back by a cubic (Catmull-Rom) that spreads nothing, and
//! what the halvings blur by themselves is taken off the kernel, so the width of the blur is the
//! same at every level.
//!
//! The textures depend on the picture's size and the kinds of its effects, not on their values:
//! a Fade needs none it had not from the start. The picture is put where what spills has most room.
//! What spills further than that is cut; only a picture that is blurred wide in any case is drawn
//! at a further halving inside the same textures instead. A shadow and a glow never cost the
//! picture itself any detail.

use super::chain::{Chain, ChainBytes, MAX_EFFECTS};

/// How a blur spreads a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlurShape {
    Box,
    Disc,
    Gaussian,
}

/// An effect of a pixel's surroundings, its lengths in the picture's own pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Area {
    Blur {
        shape: BlurShape,
        radius: f64,
    },
    Sharpen {
        amount: f64,
        radius: f64,
    },
    Bloom {
        intensity: f64,
        radius: f64,
    },
    /// `offset`: to the right and down.
    Shadow {
        offset: [f64; 2],
        blur: f64,
        opacity: f64,
    },
}

/// Most pixels a picture that is only blurred is worked on at.
const MAX_PIXELS: u64 = 1 << 24;
/// Most pixels of one picture's textures together: what all such textures and those for blending
/// may hold (1 << 26), less a blend's two on a 4K display.
const MOST_PIXELS: u64 = (1 << 26) - 2 * 3840 * 2160;
/// A full-size texture may always have this many, however small the picture is.
const LEAST_BUDGET: u64 = 1 << 21;
/// The pixels kept free for the spill along a side, both ends together: around a picture of up to
/// [`LARGE`] pixels, and around a larger one, whose textures would leave no memory for others.
const SPARE: (u32, u32) = (640, 256);
const LARGE: u64 = 1 << 23;
/// The most halvings a kernel is run at.
const MAX_LEVEL: u32 = 8;
/// The most texels a kernel reads to each side: the shader's too.
pub(super) const MAX_REACH: u32 = 12;
/// The most halvings of the picture itself.
const MAX_HALVINGS: u32 = 14;

pub(super) const HALVE: f32 = 1.0;
pub(super) const LINE: f32 = 2.0;
pub(super) const DISC: f32 = 3.0;
pub(super) const RAISE: f32 = 4.0;
pub(super) const SHARPEN: f32 = 5.0;
pub(super) const BLOOM: f32 = 6.0;
pub(super) const SHADOW: f32 = 7.0;

/// The bytes of the shader's `Area`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AreaBytes {
    pub(super) op: f32,
    /// 1: a Gaussian kernel, 0: an even one.
    pub(super) gaussian: f32,
    /// The kernel's, in the texels it reads.
    pub(super) radius: f32,
    /// Texels read to each side.
    pub(super) reach: f32,
    pub(super) step: [f32; 2],
    pub(super) shift: [f32; 2],
    /// Pixels drawn to a texel of the blurred copy, along a side.
    pub(super) scale: f32,
    pub(super) amount: f32,
    pub(super) pad: [f32; 2],
}

/// A texture of the picture's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// One of the full size.
    Full(usize),
    /// The picture halved so often (from 1).
    Halved(u32),
    /// The second of that size.
    Beside(u32),
}

/// A part of a texture: x, y, width and height.
pub type Part = [u32; 4];

/// One for each edge: left, top, right, bottom.
pub type Sides<T> = [T; 4];

/// One pass of a picture's.
#[derive(Clone, Debug, PartialEq)]
pub enum Pass {
    /// The picture itself, with the effects before the first that reads its surroundings, drawn
    /// over `part` of `to`.
    Take {
        to: Slot,
        part: Part,
        ops: Option<Box<ChainBytes>>,
    },
    /// Effects of single pixels between two others, over `part` of both.
    Ops {
        from: Slot,
        to: Slot,
        part: Part,
        ops: Box<ChainBytes>,
    },
    /// `bytes`, read from `from` (and the picture as it was in `with`), over `part` of `to`.
    Area {
        from: Slot,
        with: Slot,
        to: Slot,
        part: Part,
        bytes: AreaBytes,
    },
}

/// The textures a picture's passes need.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The picture's own size.
    native: (u32, u32),
    /// The size it is worked on at, unless it is halved for a wide blur.
    picture: (u32, u32),
    /// The full-size textures', and how many of them there are.
    size: (u32, u32),
    fulls: usize,
    levels: u32,
}

fn halved(n: u32, times: u32) -> u32 {
    n.div_ceil(1 << times.min(31)).max(1)
}

fn pixels((w, h): (u32, u32)) -> u64 {
    u64::from(w) * u64::from(h)
}

impl Layout {
    /// For `chain` on a picture of `native` pixels that lands on `landed` at most; the graphics
    /// card takes textures of `limit` a side.
    pub fn new(chain: &Chain, native: (u32, u32), landed: [f64; 2], limit: u32) -> Self {
        let native = (native.0.max(1), native.1.max(1));
        let mut picture = native;
        for _ in 0..MAX_HALVINGS {
            let half = (halved(picture.0, 1), halved(picture.1, 1));
            // A hair less than it lands on is as good: rounding never asks for twice the pixels.
            let enough = |has: u32, lands: f64| f64::from(has) >= lands * 0.999;
            let shown_smaller = enough(half.0, landed[0]) && enough(half.1, landed[1]);
            if !shown_smaller && picture.0.max(picture.1) <= limit {
                break;
            }
            picture = half;
        }
        let whole = Self::around(chain, native, picture, picture, limit);
        if whole.fits(chain) {
            return whole;
        }
        // As large as it is shown, or as there is room for, in textures of whole sixteenths of it:
        // a scale that is faded needs others only now and then, and none past the largest.
        let of = |landed: f64, own: u32| landed / f64::from(own);
        let shown = of(landed[0], picture.0).max(of(landed[1], picture.1));
        let shown = if shown > 0.0 { shown.min(1.0) } else { 1.0 };
        let scaled = |by: f64| {
            let side = |own: u32| ((f64::from(own) * by).round() as u32).clamp(1, own);
            (side(picture.0), side(picture.1))
        };
        let mut sixteenths = (shown * 16.0).ceil().max(1.0);
        loop {
            let most = sixteenths / 16.0;
            let layout = Self::around(chain, native, scaled(shown.min(most)), scaled(most), limit);
            if layout.fits(chain) || sixteenths <= 1.0 {
                return layout;
            }
            sixteenths -= 1.0;
        }
    }

    /// With textures for a picture of up to `most` pixels, and `picture` now.
    fn around(
        chain: &Chain,
        native: (u32, u32),
        picture: (u32, u32),
        most: (u32, u32),
        limit: u32,
    ) -> Self {
        let spare = if pixels(most) <= LARGE {
            SPARE.0
        } else {
            SPARE.1
        };
        // What fits around a small one: (w + room)(h + room) = the budget.
        let half_sides = f64::from(most.0 + most.1) / 2.0;
        let left = LEAST_BUDGET.saturating_sub(pixels(most)) as f64;
        let fits = (half_sides * half_sides + left).sqrt() - half_sides;
        let wanted = f64::from(chain.spill()) * f64::from(most.0) / f64::from(native.0);
        let room = fits.max(f64::from(spare)).min(wanted.ceil()).max(0.0) as u32;
        let side = |own: u32| (own + room).min(limit.max(own));
        let size = (side(most.0), side(most.1));
        Self {
            native,
            picture,
            size,
            fulls: if chain.sharpens() { 3 } else { 2 },
            levels: size.0.max(size.1).ilog2().min(MAX_LEVEL),
        }
    }

    /// Whether its textures leave the others room.
    fn fits(&self, chain: &Chain) -> bool {
        let all: u64 = self.slots().map(|s| pixels(self.size_of(s))).sum();
        let blurs_alone = !chain.keeps_its_picture();
        all <= MOST_PIXELS && !(blurs_alone && pixels(self.picture) > MAX_PIXELS)
    }

    /// The size of the texture in `slot`.
    pub fn size_of(&self, slot: Slot) -> (u32, u32) {
        match slot {
            Slot::Full(_) => self.size,
            Slot::Halved(n) | Slot::Beside(n) => (halved(self.size.0, n), halved(self.size.1, n)),
        }
    }

    /// Every texture.
    pub fn slots(&self) -> impl Iterator<Item = Slot> {
        let halved = (1..=self.levels).flat_map(|n| [Slot::Halved(n), Slot::Beside(n)]);
        (0..self.fulls).map(Slot::Full).chain(halved)
    }
}

/// What a picture's passes make, and the passes.
#[derive(Clone, Debug, PartialEq)]
pub struct Work {
    pub passes: Vec<Pass>,
    pub result: Slot,
    /// The texture's size and where the picture is in it: x, y, width and height, in texels.
    pub size: (u32, u32),
    pub picture: Part,
    /// How far what is drawn reaches past the picture's edges, in texels.
    pub spill: Sides<u32>,
    /// The effects after the last pass, drawn with the picture.
    pub rest: Chain,
}

/// A kernel as it is run: on the picture halved `level` times.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Kernel {
    level: u32,
    shape: BlurShape,
    radius: f64,
    reach: u32,
    /// How far it spreads, in texels of the full size.
    spreads: f64,
}

/// The widest Gaussian of a glow or a shadow run on the picture as it is. That is one pass over a
/// square, with no texture of the full size between two, which takes 100 texels to a pixel at this
/// width; a wider one is as good on a halved copy.
const NEAR: f64 = 1.33;

impl Kernel {
    /// Of `radius` texels of the full size, with at most `most` halvings; a Gaussian wider than
    /// `near` is run on a halved copy.
    fn new(shape: BlurShape, radius: f64, near: f64, most: u32) -> Self {
        // The widest run on the picture as it is, and on a halved one.
        let (here, below) = match shape {
            BlurShape::Gaussian => (near, 3.0),
            BlurShape::Box => (12.0, 12.0),
            BlurShape::Disc => (4.0, 8.0),
        };
        let mut level = 0;
        if radius > here {
            level = 1;
            while level < most && radius / f64::from(1 << level) > below {
                level += 1;
            }
        }
        let level = level.min(most);
        // Its texels, less what the halvings spread, each averaging a pair: variances add up.
        let four = 4f64.powi(level as i32);
        let halvings = (1.0 - 1.0 / four) / 12.0;
        let own = |square: f64| square.max(0.0).sqrt();
        let radius = match shape {
            _ if level == 0 => radius,
            BlurShape::Gaussian => own(radius * radius / four - halvings),
            BlurShape::Box => ((2.0 * radius + 1.0) / four.sqrt() - 1.0) / 2.0,
            BlurShape::Disc => own((radius + 0.5).powi(2) / four - 4.0 * halvings) - 0.5,
        }
        .clamp(0.0, below.max(here));
        let texel = f64::from(1u32 << level);
        let (reach, spreads) = match shape {
            BlurShape::Gaussian => ((3.0 * radius).ceil(), 3.0 * radius * texel + texel),
            _ => (radius.ceil(), (radius + 1.0) * texel),
        };
        Self {
            level,
            shape,
            radius,
            reach: (reach as u32).min(MAX_REACH),
            spreads: spreads + if level > 0 { 2.0 * texel } else { 0.0 },
        }
    }

    fn bytes(&self, op: f32) -> AreaBytes {
        AreaBytes {
            op,
            gaussian: f32::from(u8::from(self.shape == BlurShape::Gaussian)),
            radius: self.radius as f32,
            reach: self.reach as f32,
            scale: (1u32 << self.level) as f32,
            ..AreaBytes::default()
        }
    }
}

const ACROSS: [f32; 2] = [1.0, 0.0];
const DOWN: [f32; 2] = [0.0, 1.0];

impl Area {
    /// Its kernel at `scale` texels to a pixel of the picture.
    fn kernel(&self, scale: f64, most: u32) -> Kernel {
        let (shape, radius) = match *self {
            Self::Blur { shape, radius } => (shape, radius),
            Self::Sharpen { radius, .. } | Self::Bloom { radius, .. } => {
                (BlurShape::Gaussian, radius)
            }
            Self::Shadow { blur, .. } => (BlurShape::Gaussian, blur),
        };
        let near = match self {
            Self::Bloom { .. } | Self::Shadow { .. } => NEAR,
            _ => 3.0,
        };
        Kernel::new(shape, radius * scale, near, most)
    }

    /// How far it spreads the picture past each of its edges, in texels.
    fn spill(&self, scale: f64, most: u32) -> Sides<f64> {
        let spreads = self.kernel(scale, most).spreads;
        match *self {
            Self::Sharpen { .. } => [0.0; 4],
            Self::Shadow { offset: [x, y], .. } => {
                [-x, -y, x, y].map(|v| (v * scale + spreads + 1.0).max(0.0))
            }
            _ => [spreads; 4],
        }
    }
}

fn added<const N: usize>(mut sum: [f64; N], more: [f64; N]) -> [f64; N] {
    for (s, m) in sum.iter_mut().zip(more) {
        *s += m;
    }
    sum
}

/// `part` of a texture of `size` with `by` texels more at each edge, as far as there are any.
fn grown([x, y, w, h]: Part, [l, t, r, b]: Sides<u32>, size: (u32, u32)) -> Part {
    let (left, top) = (x.saturating_sub(l), y.saturating_sub(t));
    let right = (x + w).saturating_add(r).min(size.0);
    let bottom = (y + h).saturating_add(b).min(size.1);
    let (w, h) = (right.saturating_sub(left), bottom.saturating_sub(top));
    [left, top, w, h]
}

/// Where a picture begins that `room` texels are left beside, `before` of them wanted on this
/// side and `after` on the other: in the middle if that is enough for both, each giving way by its
/// share where there is not enough.
fn seat(room: u32, before: f64, after: f64) -> u32 {
    let (all, wanted) = (f64::from(room), before + after);
    let at = if wanted > all {
        all * before / wanted
    } else {
        (all / 2.0).floor().clamp(
            before.ceil().min(all),
            (all - after.ceil()).max(before.ceil().min(all)),
        )
    };
    (at as u32).min(room)
}

/// How many more times a picture may be halved unseen: as often as its last blur's kernel is, if
/// nothing after that makes a new edge.
fn blurred_away(areas: &[(usize, Area)], scale: f64, most: u32) -> u32 {
    let blur = (areas.iter()).rfind(|(_, a)| matches!(a, Area::Blur { .. }));
    match (blur, areas.last()) {
        (Some((at, blur)), Some((last, _))) if at == last => blur.kernel(scale, most).level,
        _ => 0,
    }
}

/// `part` on the texture halved `times`, with a few texels more all round for what reads it.
fn part_halved([x, y, w, h]: Part, times: u32, size: (u32, u32)) -> Part {
    let (l, t) = (x >> times, y >> times);
    let part = [l, t, halved(x + w, times) - l, halved(y + h, times) - t];
    grown(part, [2; 4], size)
}

/// The passes under way: which full texture holds the picture so far.
struct Making<'a> {
    layout: &'a Layout,
    passes: Vec<Pass>,
    now: usize,
}

impl Making<'_> {
    fn other(&self) -> usize {
        1 - self.now
    }

    fn area(&mut self, from: Slot, to: Slot, part: Part, bytes: AreaBytes) {
        self.passes.push(Pass::Area {
            from,
            with: Slot::Full(self.now),
            to,
            part,
            bytes,
        });
    }

    /// Blurs the picture (`before` is the part it has now, `after` the part it has then) by a
    /// kernel run on a halved copy; where that is.
    fn blurred_below(&mut self, kernel: &Kernel, before: Part, after: Part) -> Slot {
        let mut from = Slot::Full(self.now);
        for n in 1..=kernel.level {
            let to = Slot::Halved(n);
            let part = part_halved(before, n, self.layout.size_of(to));
            self.area(from, to, part, kernel.bytes(HALVE));
            from = to;
        }
        let beside = Slot::Beside(kernel.level);
        let part = part_halved(after, kernel.level, self.layout.size_of(beside));
        if kernel.shape == BlurShape::Disc {
            self.area(from, beside, part, kernel.bytes(DISC));
            return beside;
        }
        for (from, to, step) in [(from, beside, ACROSS), (beside, from, DOWN)] {
            let line = AreaBytes {
                step,
                ..kernel.bytes(LINE)
            };
            self.area(from, to, part, line);
        }
        from
    }

    fn draw(&mut self, area: &Area, kernel: &Kernel, before: Part, after: Part) {
        let to = Slot::Full(self.other());
        let here = kernel.level == 0;
        let (op, amount, shift) = match *area {
            Area::Blur { .. } if here && kernel.shape == BlurShape::Disc => (DISC, 0.0, [0.0; 2]),
            Area::Blur { .. } if here => {
                // Down the other's columns, back into this one.
                let across = AreaBytes {
                    step: ACROSS,
                    ..kernel.bytes(LINE)
                };
                self.area(Slot::Full(self.now), to, after, across);
                let down = AreaBytes {
                    step: DOWN,
                    ..kernel.bytes(LINE)
                };
                self.passes.push(Pass::Area {
                    from: to,
                    with: to,
                    to: Slot::Full(self.now),
                    part: after,
                    bytes: down,
                });
                return;
            }
            Area::Blur { .. } => (RAISE, 0.0, [0.0; 2]),
            Area::Sharpen { amount, .. } => (SHARPEN, amount, [0.0; 2]),
            Area::Bloom { intensity, .. } => (BLOOM, intensity, [0.0; 2]),
            Area::Shadow {
                offset, opacity, ..
            } => (SHADOW, opacity, offset),
        };
        let shift = shift.map(|v| v as f32);
        let from = if op == DISC || here && op != SHARPEN {
            // Read as it is: a square of it for each pixel.
            Slot::Full(self.now)
        } else if here {
            // The columns are run as the result is put together.
            let line = AreaBytes {
                step: ACROSS,
                ..kernel.bytes(LINE)
            };
            self.area(Slot::Full(self.now), Slot::Full(2), after, line);
            Slot::Full(2)
        } else {
            self.blurred_below(kernel, before, after)
        };
        let bytes = AreaBytes {
            step: DOWN,
            shift,
            amount: amount as f32,
            ..kernel.bytes(op)
        };
        self.area(from, to, after, bytes);
        self.now = self.other();
    }
}

impl Work {
    /// The passes of `chain` in the textures of `layout`; `None` when it needs none now.
    pub fn new(chain: &Chain, layout: &Layout) -> Option<Self> {
        let areas = chain.areas();
        if areas.is_empty() {
            return None;
        }
        // A wide blur's picture is halved until all that spills has room; else that is cut.
        let mut halvings = 0;
        let own = f64::from(layout.picture.0) / f64::from(layout.native.0);
        let scale_at = |halvings: u32| own / f64::from(1u32 << halvings);
        let most = blurred_away(&areas, own, layout.levels);
        let (scale, picture, spills) = loop {
            let scale = scale_at(halvings);
            let own = [layout.picture.0, layout.picture.1].map(|v| halved(v, halvings));
            let [w, h] = own;
            let spills: Vec<Sides<f64>> = (areas.iter())
                .map(|(_, a)| a.spill(scale, layout.levels))
                .collect();
            let [l, t, r, b] = (spills.iter()).fold([0.0; 4], |sum, s| added(sum, *s));
            let room = [
                layout.size.0.saturating_sub(w),
                layout.size.1.saturating_sub(h),
            ];
            let [across, down] = room;
            let enough = l + r <= f64::from(across) && t + b <= f64::from(down);
            if enough || halvings >= most.min(MAX_HALVINGS) {
                let picture = [seat(across, l, r), seat(down, t, b), w, h];
                break (scale, picture, spills);
            }
            halvings += 1;
        };
        let mut making = Making {
            layout,
            passes: Vec::new(),
            now: 0,
        };
        let first = areas.first().map_or(0, |(before, _)| *before);
        making.passes.push(Pass::Take {
            to: Slot::Full(0),
            part: picture,
            ops: (first > 0).then(|| Box::new(chain.ops(0, first))),
        });
        let share = |v: u32, of: u32| v as f32 / of as f32;
        let [x, y, w, h] = picture;
        let place = [
            share(x, layout.size.0),
            share(y, layout.size.1),
            share(w, layout.size.0),
            share(h, layout.size.1),
        ];
        let (mut done, mut spilt) = (first, [0.0; 4]);
        for ((before, area), spill) in areas.iter().zip(spills) {
            let part = |spilt: Sides<f64>| {
                let whole = spilt.map(|v| v.ceil() as u32);
                grown(picture, whole, layout.size)
            };
            if *before > done {
                let to = Slot::Full(making.other());
                let ops = ChainBytes {
                    place,
                    ..chain.ops(done, *before)
                };
                making.passes.push(Pass::Ops {
                    from: Slot::Full(making.now),
                    to,
                    part: part(spilt),
                    ops: Box::new(ops),
                });
                making.now = making.other();
                done = *before;
            }
            let area = match *area {
                Area::Shadow {
                    offset,
                    blur,
                    opacity,
                } => Area::Shadow {
                    offset: offset.map(|v| v * scale),
                    blur,
                    opacity,
                },
                area => area,
            };
            let kernel = area.kernel(scale, layout.levels);
            let after = added(spilt, spill);
            making.draw(&area, &kernel, part(spilt), part(after));
            spilt = after;
        }
        let [left, top, wide, high] = {
            let whole = spilt.map(|v| v.ceil() as u32);
            grown(picture, whole, layout.size)
        };
        Some(Self {
            passes: making.passes,
            result: Slot::Full(making.now),
            size: layout.size,
            picture,
            spill: [x - left, y - top, left + wide - x - w, top + high - y - h],
            rest: chain.after(done, place),
        })
    }
}

/// The most entries of a chain's.
pub(super) type Areas = [Option<(u8, Area)>; MAX_EFFECTS];

#[cfg(test)]
pub mod reference {
    //! The passes run as the shader runs them, in Rust.

    use super::*;

    /// Premultiplied RGBA, row by row, rounded to bytes as a texture holds them.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Image {
        pub size: (u32, u32),
        pub px: Vec<[f32; 4]>,
    }

    fn stored(px: [f32; 4]) -> [f32; 4] {
        px.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() / 255.0)
    }

    impl Image {
        pub fn empty(size: (u32, u32)) -> Self {
            let n = size.0 as usize * size.1 as usize;
            Self {
                size,
                px: vec![[0.0; 4]; n],
            }
        }

        pub fn of(size: (u32, u32), px: impl Fn(u32, u32) -> [f32; 4]) -> Self {
            let mut out = Self::empty(size);
            for y in 0..size.1 {
                for x in 0..size.0 {
                    out.px[(y * size.0 + x) as usize] = stored(px(x, y));
                }
            }
            out
        }

        /// The texel, nothing outside.
        pub fn at(&self, x: i64, y: i64) -> [f32; 4] {
            let inside = |v: i64, of: u32| (0..i64::from(of)).contains(&v);
            if inside(x, self.size.0) && inside(y, self.size.1) {
                self.px[(y * i64::from(self.size.0) + x) as usize]
            } else {
                [0.0; 4]
            }
        }
    }

    fn add(sum: &mut [f32; 4], px: [f32; 4], by: f32) {
        for (s, v) in sum.iter_mut().zip(px) {
            *s += v * by;
        }
    }

    fn weight(a: &AreaBytes, d: f32) -> f32 {
        if a.gaussian > 0.5 {
            if d == 0.0 {
                1.0
            } else {
                (-(d * d) / (2.0 * a.radius * a.radius)).exp()
            }
        } else {
            (a.radius + 1.0 - d).clamp(0.0, 1.0)
        }
    }

    fn line(a: &AreaBytes, from: &Image, x: i64, y: i64) -> [f32; 4] {
        let (mut sum, mut total) = ([0.0; 4], 0.0);
        let n = a.reach as i64;
        for i in -n..=n {
            let w = weight(a, i.abs() as f32);
            let (dx, dy) = (i * a.step[0] as i64, i * a.step[1] as i64);
            add(&mut sum, from.at(x + dx, y + dy), w);
            total += w;
        }
        sum.map(|v| v / total)
    }

    fn near(a: &AreaBytes, from: &Image, x: i64, y: i64) -> [f32; 4] {
        let back = a.shift.map(|v| -v);
        let part = back.map(|v| v - v.floor());
        let n = a.reach as i64;
        let side = |i: i64, f: f32| {
            let one = |i: i64| {
                if i.abs() <= n {
                    weight(a, i.abs() as f32)
                } else {
                    0.0
                }
            };
            one(i) * (1.0 - f) + one(i - 1) * f
        };
        let (mut sum, mut total) = ([0.0; 4], 0.0);
        for j in -n..=n + 1 {
            for i in -n..=n + 1 {
                let w = side(i, part[0]) * side(j, part[1]);
                let at = (
                    x + back[0].floor() as i64 + i,
                    y + back[1].floor() as i64 + j,
                );
                add(&mut sum, from.at(at.0, at.1), w);
                total += w;
            }
        }
        sum.map(|v| v / total)
    }

    fn cubic(f: f32) -> [f32; 4] {
        let (two, three) = (f * f, f * f * f);
        [
            -0.5 * f + two - 0.5 * three,
            1.0 - 2.5 * two + 1.5 * three,
            0.5 * f + 2.0 * two - 1.5 * three,
            -0.5 * two + 0.5 * three,
        ]
    }

    fn raised(a: &AreaBytes, from: &Image, x: i64, y: i64) -> [f32; 4] {
        let at = |v: i64, shift: f32| (v as f32 + 0.5 - shift) / a.scale - 0.5;
        let (px, py) = (at(x, a.shift[0]), at(y, a.shift[1]));
        let (wx, wy) = (cubic(px - px.floor()), cubic(py - py.floor()));
        let mut sum = [0.0; 4];
        for (j, v) in (0i64..).zip(wy) {
            for (i, u) in (0i64..).zip(wx) {
                let texel = from.at(px.floor() as i64 + i - 1, py.floor() as i64 + j - 1);
                add(&mut sum, texel, u * v);
            }
        }
        // It may swing past a hard edge: no colour above its alpha.
        let alpha = sum[3].clamp(0.0, 1.0);
        sum.map(|v| v.clamp(0.0, alpha))
    }

    fn luma([r, g, b, a]: [f32; 4]) -> f32 {
        (0.2126 * r + 0.7152 * g + 0.0722 * b) / a
    }

    fn drawn(a: &AreaBytes, from: &Image, with: &Image, x: i64, y: i64) -> [f32; 4] {
        if a.op == HALVE {
            let mut sum = [0.0; 4];
            for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                add(&mut sum, from.at(2 * x + i, 2 * y + j), 0.25);
            }
            return sum;
        }
        if a.op == DISC {
            let (mut sum, mut total) = ([0.0; 4], 0.0);
            let n = a.reach as i64;
            for j in -n..=n {
                for i in -n..=n {
                    let w = weight(a, (i as f32).hypot(j as f32));
                    add(&mut sum, from.at(x + i, y + j), w);
                    total += w;
                }
            }
            return sum.map(|v| v / total);
        }
        let soft = if a.scale > 1.5 && a.op != LINE {
            raised(a, from, x, y)
        } else if a.op == BLOOM || a.op == SHADOW {
            near(a, from, x, y)
        } else {
            line(a, from, x, y)
        };
        if a.op == LINE || a.op == RAISE {
            return soft;
        }
        let own = with.at(x, y);
        let [r, g, b, alpha] = own;
        if a.op == SHARPEN {
            if alpha <= 0.0 || soft[3] <= 0.0 {
                return own;
            }
            let more = a.amount * (luma(own) - luma(soft));
            let up = |v: f32| (v / alpha + more).clamp(0.0, 1.0) * alpha;
            return [up(r), up(g), up(b), alpha];
        }
        if a.op == BLOOM {
            let mut out = own;
            for (o, s) in out.iter_mut().zip(soft) {
                let glow = s * a.amount;
                *o = *o + glow - *o * glow;
            }
            return out;
        }
        [r, g, b, alpha + soft[3] * a.amount * (1.0 - alpha)]
    }

    /// `f` over `part` of an empty texture of `size`.
    fn over(size: (u32, u32), part: Part, f: impl Fn(u32, u32) -> [f32; 4]) -> Image {
        let [x0, y0, w, h] = part;
        Image::of(size, |x, y| {
            if (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y) {
                f(x, y)
            } else {
                [0.0; 4]
            }
        })
    }

    /// `picture` read smoothly at `at` (texels), its edge going on outside.
    pub fn smooth(picture: &Image, at: [f32; 2]) -> [f32; 4] {
        let clamped = |x: f32, y: f32| {
            let side = |v: f32, n: u32| (v as i64).clamp(0, i64::from(n) - 1);
            picture.at(side(x, picture.size.0), side(y, picture.size.1))
        };
        let [x, y] = at.map(|v| v - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let mut out = [0.0; 4];
        for (i, u) in [(0.0, 1.0 - fx), (1.0, fx)] {
            for (j, v) in [(0.0, 1.0 - fy), (1.0, fy)] {
                add(&mut out, clamped(x.floor() + i, y.floor() + j), u * v);
            }
        }
        out
    }

    /// What `work` makes of `picture`, before its [`Work::rest`].
    pub fn run(work: &Work, layout: &Layout, picture: &Image) -> Image {
        let mut held: Vec<(Slot, Image)> = Vec::new();
        for pass in &work.passes {
            let get = |slot: Slot| {
                let found = held.iter().find(|(s, _)| *s == slot);
                &found
                    .unwrap_or_else(|| panic!("{slot:?} is read before it is drawn"))
                    .1
            };
            let chain = |ops: &ChainBytes| Chain::packed(*ops);
            let (to, image) = match pass {
                Pass::Take { to, part, ops } => {
                    let [x0, y0, w, h] = *part;
                    let image = over(layout.size_of(*to), *part, |x, y| {
                        let uv = [
                            (x as f32 + 0.5 - x0 as f32) / w as f32,
                            (y as f32 + 0.5 - y0 as f32) / h as f32,
                        ];
                        let (pw, ph) = picture.size;
                        let px = smooth(picture, [uv[0] * pw as f32, uv[1] * ph as f32]);
                        ops.as_ref().map_or(px, |o| chain(o).apply(px, uv))
                    });
                    (*to, image)
                }
                Pass::Ops {
                    from,
                    to,
                    part,
                    ops,
                } => {
                    assert_ne!(from, to);
                    let size = layout.size_of(*to);
                    let image = over(size, *part, |x, y| {
                        let uv = [
                            (x as f32 + 0.5) / size.0 as f32,
                            (y as f32 + 0.5) / size.1 as f32,
                        ];
                        chain(ops).apply(get(*from).at(x.into(), y.into()), ops.whole(uv))
                    });
                    (*to, image)
                }
                Pass::Area {
                    from,
                    with,
                    to,
                    part,
                    bytes,
                } => {
                    assert!(from != to && with != to, "{pass:?} reads what it draws");
                    let image = over(layout.size_of(*to), *part, |x, y| {
                        drawn(bytes, get(*from), get(*with), x.into(), y.into())
                    });
                    (*to, image)
                }
            };
            held.retain(|(s, _)| *s != to);
            held.push((to, image));
        }
        let at = held.iter().position(|(s, _)| *s == work.result).unwrap();
        held.swap_remove(at).1
    }
}
