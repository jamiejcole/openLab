// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects that read a pixel's surroundings (blur, sharpen, bloom, shadow): the passes that
//! draw them into textures of the picture's own, and how large those are.
//!
//! The picture is worked on at its own pixels, or at the nearest halving of them that is no
//! smaller than where it lands, with room around it for what an effect spills past its edge. A
//! wide kernel is run on a halved copy, so no pass reads more than a bounded number of texels
//! whatever the radius: the copy is brought back by a cubic (Catmull-Rom) that spreads nothing, and
//! what the halvings blur by themselves is taken off the kernel, so the width of the blur is the
//! same at every level.
//!
//! The textures depend on the picture's size and the kinds of its effects, not on their values:
//! a Fade needs none it had not from the start. What spills further than there is room for has the
//! picture drawn at a further halving inside the same textures.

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

/// Most pixels of one full-size texture: a 4K picture with its spill (64 MiB).
const MAX_PIXELS: u64 = 1 << 24;
/// A picture may always have this many, however small it is itself.
const LEAST_BUDGET: u64 = 1 << 21;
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
    /// The fewest times it is halved.
    halvings: u32,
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
    /// For `chain` on a picture of `native` pixels that lands on `landed` at most.
    pub fn new(chain: &Chain, native: (u32, u32), landed: [f64; 2]) -> Self {
        let native = (native.0.max(1), native.1.max(1));
        let at = |k: u32| (halved(native.0, k), halved(native.1, k));
        let mut halvings = 0;
        while halvings < MAX_HALVINGS {
            let (w, h) = at(halvings + 1);
            let still_enough = f64::from(w) >= landed[0] && f64::from(h) >= landed[1];
            if !still_enough && pixels(at(halvings)) <= MAX_PIXELS {
                break;
            }
            halvings += 1;
        }
        let picture = at(halvings);
        let budget = (2 * pixels(picture)).clamp(LEAST_BUDGET, MAX_PIXELS);
        // What fits around the picture: (w + 2m)(h + 2m) = budget.
        let half_sides = f64::from(picture.0 + picture.1) / 2.0;
        let spare = budget.saturating_sub(pixels(picture)) as f64;
        let fits = ((half_sides * half_sides + spare).sqrt() - half_sides) / 2.0;
        let wanted = f64::from(chain.spill()) / f64::from(1 << halvings);
        let room = fits.min(wanted).max(0.0) as u32;
        let size = (picture.0 + 2 * room, picture.1 + 2 * room);
        // A Gaussian that fits is no wider than a sixth of a side.
        let widest = (size.0.min(size.1) / 6).max(1);
        Self {
            native,
            halvings,
            size,
            fulls: if chain.keeps_its_picture() { 3 } else { 2 },
            levels: widest.ilog2().min(MAX_LEVEL),
        }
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
    /// How far what is drawn reaches past the picture, in texels.
    pub spill: u32,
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

impl Kernel {
    /// Of `radius` texels of the full size, with at most `most` halvings.
    fn new(shape: BlurShape, radius: f64, most: u32) -> Self {
        // The widest run on the picture as it is, and on a halved one.
        let (here, below) = match shape {
            BlurShape::Gaussian => (3.0, 3.0),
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
        Kernel::new(shape, radius * scale, most)
    }

    /// How far it spreads the picture past its edge, in texels.
    fn spill(&self, scale: f64, most: u32) -> f64 {
        let kernel = self.kernel(scale, most);
        match *self {
            Self::Sharpen { .. } => 0.0,
            Self::Shadow { offset: [x, y], .. } => {
                x.abs().max(y.abs()) * scale + kernel.spreads + 1.0
            }
            _ => kernel.spreads,
        }
    }
}

/// `part` of a texture of `size` with `by` texels more all round, as far as there are any.
fn grown([x, y, w, h]: Part, by: u32, size: (u32, u32)) -> Part {
    let (l, t) = (x.saturating_sub(by), y.saturating_sub(by));
    let r = (x + w).saturating_add(by).min(size.0);
    let b = (y + h).saturating_add(by).min(size.1);
    [l, t, r.saturating_sub(l), b.saturating_sub(t)]
}

/// `part` on the texture halved `times`, with a few texels more all round for what reads it.
fn part_halved([x, y, w, h]: Part, times: u32, size: (u32, u32)) -> Part {
    let (l, t) = (x >> times, y >> times);
    let part = [l, t, halved(x + w, times) - l, halved(y + h, times) - t];
    grown(part, 2, size)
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
        let from = if op == DISC {
            Slot::Full(self.now)
        } else if here {
            // The columns are run as the result is put together.
            let line = AreaBytes {
                step: ACROSS,
                shift,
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
        // Halved until all that spills has room; past the last halving it is cut.
        let mut halvings = layout.halvings;
        let (scale, picture, spills) = loop {
            let scale = 1.0 / f64::from(1u32 << halvings);
            let (w, h) = (
                halved(layout.native.0, halvings),
                halved(layout.native.1, halvings),
            );
            let room = (layout.size.0 - w).min(layout.size.1 - h) / 2;
            let spills: Vec<f64> = (areas.iter())
                .map(|(_, a)| a.spill(scale, layout.levels))
                .collect();
            if spills.iter().sum::<f64>() <= f64::from(room) || halvings >= MAX_HALVINGS {
                let at = |size: u32, own: u32| (size - own) / 2;
                let picture = [at(layout.size.0, w), at(layout.size.1, h), w, h];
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
        let (mut done, mut spilt) = (first, 0.0);
        for ((before, area), spill) in areas.iter().zip(spills) {
            let part = |spilt: f64| grown(picture, f64::ceil(spilt) as u32, layout.size);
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
            making.draw(&area, &kernel, part(spilt), part(spilt + spill));
            spilt += spill;
        }
        Some(Self {
            passes: making.passes,
            result: Slot::Full(making.now),
            size: layout.size,
            picture,
            spill: spilt.ceil() as u32,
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

    fn line_at(a: &AreaBytes, from: &Image, x: i64, y: i64) -> [f32; 4] {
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

    fn line(a: &AreaBytes, from: &Image, x: i64, y: i64) -> [f32; 4] {
        let back = -(a.shift[0] * a.step[0] + a.shift[1] * a.step[1]);
        let (whole, part) = (back.floor(), back - back.floor());
        let at = |more: f32| {
            let by = whole + more;
            line_at(
                a,
                from,
                x + (by * a.step[0]) as i64,
                y + (by * a.step[1]) as i64,
            )
        };
        let mut out = [0.0; 4];
        add(&mut out, at(0.0), 1.0 - part);
        if part > 0.0 {
            add(&mut out, at(1.0), part);
        }
        out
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
