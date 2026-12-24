// SPDX-License-Identifier: GPL-3.0-or-later

//! The video effects, their ranges, and a cue's chain of them packed for the shader.
//!
//! Every effect becomes one of four operations: an affine map of the colour (colour, exposure,
//! tint, invert, temperature), a power (gamma), a key or a shutter, or one of the effects that
//! read a pixel's surroundings (`area`). An effect at its neutral values becomes none, so it
//! leaves the picture bit for bit.

use crate::load::Shed;

use super::area::{Area, Areas, BlurShape};
use super::blend::{BlendMode, unit};

/// Most effects of one picture: the shader's `MAX_OPS`.
pub const MAX_EFFECTS: usize = 8;

/// The values a parameter takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    /// The value at which the effect does nothing (with its other parameters at theirs).
    pub neutral: f64,
}

impl Range {
    const fn new(min: f64, max: f64, neutral: f64) -> Self {
        Self { min, max, neutral }
    }

    /// The value in the range nearest to `v`; the neutral one for what is not a number.
    pub fn fit(self, v: f64) -> f64 {
        if v.is_nan() {
            self.neutral
        } else {
            v.clamp(self.min, self.max)
        }
    }
}

/// The colour temperature of the white a picture is made for (CIE D65): no change.
pub const NEUTRAL_KELVIN: f64 = 6504.0;

/// Every parameter's range.
pub mod ranges {
    use super::{NEUTRAL_KELVIN, Range};

    /// Added to every channel, in full scales.
    pub const BRIGHTNESS: Range = Range::new(-1.0, 1.0, 0.0);
    /// A factor about mid grey.
    pub const CONTRAST: Range = Range::new(0.0, 4.0, 1.0);
    /// Degrees.
    pub const HUE: Range = Range::new(-180.0, 180.0, 0.0);
    pub const SATURATION: Range = Range::new(0.0, 4.0, 1.0);
    /// Stops: the value is multiplied by 2 to this power.
    pub const EXPOSURE: Range = Range::new(-8.0, 8.0, 0.0);
    /// The value is raised to this power.
    pub const GAMMA: Range = Range::new(0.1, 10.0, 1.0);
    pub const TINT_AMOUNT: Range = Range::new(0.0, 1.0, 0.0);
    /// A channel of the tint's colour.
    pub const TINT_CHANNEL: Range = Range::new(0.0, 1.0, 1.0);
    /// What black becomes.
    pub const INVERT_MIN: Range = Range::new(0.0, 1.0, 0.0);
    /// What white becomes.
    pub const INVERT_MAX: Range = Range::new(0.0, 1.0, 1.0);
    /// Kelvin: the range of the CIE daylight formula.
    pub const TEMPERATURE: Range = Range::new(4000.0, 25_000.0, NEUTRAL_KELVIN);
    /// How far the screen's channel must stand above the others to be keyed out.
    pub const KEY_THRESHOLD: Range = Range::new(0.0, 1.0, 1.0);
    pub const KEY_SOFTNESS: Range = Range::new(0.0, 1.0, 0.0);
    /// How much of the screen's colour left on what stays is taken off.
    pub const KEY_SPILL: Range = Range::new(0.0, 1.0, 0.0);
    /// A side brought in, in picture widths or heights.
    pub const SHUTTER_SIDE: Range = Range::new(0.0, 1.0, 0.0);
    /// The soft edge's width, in picture widths or heights.
    pub const SHUTTER_SOFTNESS: Range = Range::new(0.0, 1.0, 0.0);
    /// Pixels of the picture; a Gaussian's is its standard deviation, here and below.
    pub const BLUR_RADIUS: Range = Range::new(0.0, 400.0, 0.0);
    pub const SHARPEN_AMOUNT: Range = Range::new(0.0, 2.0, 0.0);
    pub const SHARPEN_RADIUS: Range = Range::new(0.0, 100.0, 0.0);
    pub const BLOOM_INTENSITY: Range = Range::new(0.0, 1.0, 0.0);
    pub const BLOOM_RADIUS: Range = Range::new(0.0, 100.0, 0.0);
    /// Pixels of the picture.
    pub const SHADOW_DISTANCE: Range = Range::new(0.0, 400.0, 0.0);
    /// Degrees from the right, anticlockwise.
    pub const SHADOW_ANGLE: Range = Range::new(-360.0, 360.0, 0.0);
    pub const SHADOW_BLUR: Range = Range::new(0.0, 400.0, 0.0);
    pub const SHADOW_OPACITY: Range = Range::new(0.0, 1.0, 0.0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TintMode {
    Sepia,
    /// The picture's brightness in the tint's colour.
    Colour,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Green,
    Blue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Rectangle,
    Ellipse,
}

/// One video effect with its values, as they were stored: [`Chain::new`] fits them to their
/// [`ranges`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    Colour {
        brightness: f64,
        contrast: f64,
        hue: f64,
        saturation: f64,
    },
    Exposure {
        stops: f64,
    },
    Gamma {
        power: f64,
    },
    Tint {
        mode: TintMode,
        rgb: [f64; 3],
        amount: f64,
    },
    /// Black becomes `min` and white `max`: inverted with `min` 1 and `max` 0.
    Invert {
        min: f64,
        max: f64,
    },
    Temperature {
        kelvin: f64,
    },
    Key {
        screen: Screen,
        threshold: f64,
        softness: f64,
        spill: f64,
    },
    Shutter {
        shape: Shape,
        left: f64,
        right: f64,
        top: f64,
        bottom: f64,
        softness: f64,
    },
    Blur {
        shape: BlurShape,
        radius: f64,
    },
    /// Of the brightness alone.
    Sharpen {
        amount: f64,
        radius: f64,
    },
    Bloom {
        intensity: f64,
        radius: f64,
    },
    /// A black one behind the picture.
    Shadow {
        distance: f64,
        angle: f64,
        blur: f64,
        opacity: f64,
    },
}

pub(super) const AFFINE: f32 = 1.0;
pub(super) const POWER: f32 = 2.0;
pub(super) const KEY: f32 = 3.0;
pub(super) const SHUTTER: f32 = 4.0;

/// The bytes of the shader's `Op`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OpBytes {
    pub(super) head: [f32; 4],
    pub(super) a: [f32; 4],
    pub(super) b: [f32; 4],
    pub(super) c: [f32; 4],
}

#[cfg(test)]
impl ChainBytes {
    pub fn blends(&self) -> bool {
        self.mode != 0.0
    }

    pub fn is_finite(&self) -> bool {
        (self.ops.iter())
            .flat_map(|op| [op.head, op.a, op.b, op.c])
            .flatten()
            .chain([self.count, self.mode])
            .chain(self.origin)
            .chain(self.place)
            .all(f32::is_finite)
    }
}

/// The bytes of the shader's `Effects`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChainBytes {
    pub(super) count: f32,
    pub(super) mode: f32,
    pub(super) origin: [f32; 2],
    /// Where the picture is in its texture: x, y, width and height, in fractions of it.
    pub(super) place: [f32; 4],
    pub(super) ops: [OpBytes; MAX_EFFECTS],
}

impl Default for ChainBytes {
    fn default() -> Self {
        Self {
            count: 0.0,
            mode: 0.0,
            origin: [0.0; 2],
            place: [0.0, 0.0, 1.0, 1.0],
            ops: Default::default(),
        }
    }
}

type Matrix = [[f64; 3]; 3];

const IDENTITY: Matrix = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// `v -> matrix x (v x mul + add)`.
fn affine(matrix: Matrix, mul: [f64; 3], add: f64) -> OpBytes {
    let row = |[x, y, z]: [f64; 3], w: f64| [x as f32, y as f32, z as f32, w as f32];
    let ([r0, r1, r2], [m0, m1, m2]) = (matrix, mul);
    let add = add as f32;
    OpBytes {
        head: [AFFINE, add, add, add],
        a: row(r0, m0),
        b: row(r1, m1),
        c: row(r2, m2),
    }
}

fn times(a: Matrix, b: Matrix) -> Matrix {
    let [b0, b1, b2] = b;
    a.map(|[x, y, z]| {
        let mut out = [0.0; 3];
        for (((o, p), q), r) in out.iter_mut().zip(b0).zip(b1).zip(b2) {
            *o = x * p + y * q + z * r;
        }
        out
    })
}

/// The saturation matrix of W3C "Filter Effects Module Level 1".
fn saturate_matrix(s: f64) -> Matrix {
    [
        [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
        [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
    ]
}

/// The hue rotation matrix of W3C "Filter Effects Module Level 1".
fn hue_matrix(degrees: f64) -> Matrix {
    let (s, c) = degrees.to_radians().sin_cos();
    [
        [
            0.213 + c * 0.787 - s * 0.213,
            0.715 - c * 0.715 - s * 0.715,
            0.072 - c * 0.072 + s * 0.928,
        ],
        [
            0.213 - c * 0.213 + s * 0.143,
            0.715 + c * 0.285 + s * 0.140,
            0.072 - c * 0.072 - s * 0.283,
        ],
        [
            0.213 - c * 0.213 - s * 0.787,
            0.715 - c * 0.715 + s * 0.715,
            0.072 + c * 0.928 + s * 0.072,
        ],
    ]
}

/// The x chromaticity of CIE daylight at `kelvin`: one polynomial to 7000 K, another above.
fn daylight_x(kelvin: f64) -> f64 {
    let t = 1000.0 / kelvin;
    if kelvin <= 7000.0 {
        0.244_063 + t * (0.099_11 + t * (2.967_8 - t * 4.607_0))
    } else {
        0.237_040 + t * (0.247_48 + t * (1.901_8 - t * 2.006_4))
    }
}

/// The stored (sRGB, IEC 61966-2-1) values of a white of `kelvin` at luminance 1: the CIE
/// daylight locus (CIE 15) turned to linear sRGB and encoded.
fn white(kelvin: f64) -> [f64; 3] {
    let x = daylight_x(kelvin);
    let y = -3.0 * x * x + 2.87 * x - 0.275;
    let (big_x, big_z) = (x / y, (1.0 - x - y) / y);
    let encode = |v: f64| {
        let v = v.max(0.0);
        if v <= 0.003_130_8 {
            12.92 * v
        } else {
            1.055 * v.powf(1.0 / 2.4) - 0.055
        }
    };
    [
        encode(3.240_6 * big_x - 1.537_2 - 0.498_6 * big_z),
        encode(-0.968_9 * big_x + 1.875_8 + 0.041_5 * big_z),
        encode(0.055_7 * big_x - 0.204_0 + 1.057_0 * big_z),
    ]
}

impl Effect {
    /// The operation the effect is, its values fitted to their ranges (here and in
    /// [`Effect::area`] alone); `None` at its neutral values.
    fn op(self) -> Option<OpBytes> {
        use ranges as r;
        match self {
            Self::Colour {
                brightness,
                contrast,
                hue,
                saturation,
            } => {
                let brightness = r::BRIGHTNESS.fit(brightness);
                let contrast = r::CONTRAST.fit(contrast);
                let hue = r::HUE.fit(hue);
                let saturation = r::SATURATION.fit(saturation);
                if brightness == 0.0 && contrast == 1.0 && hue == 0.0 && saturation == 1.0 {
                    return None;
                }
                let mut matrix = IDENTITY;
                if saturation != 1.0 {
                    matrix = saturate_matrix(saturation);
                }
                if hue != 0.0 {
                    matrix = times(hue_matrix(hue), matrix);
                }
                // Contrast about mid grey, then brightness.
                let add = 0.5 - 0.5 * contrast + brightness;
                Some(affine(matrix, [contrast; 3], add))
            }
            Self::Exposure { stops } => {
                let stops = r::EXPOSURE.fit(stops);
                (stops != 0.0).then(|| affine(IDENTITY, [stops.exp2(); 3], 0.0))
            }
            Self::Gamma { power } => {
                let power = r::GAMMA.fit(power);
                (power != 1.0).then(|| OpBytes {
                    head: [POWER, power as f32, 0.0, 0.0],
                    ..OpBytes::default()
                })
            }
            Self::Tint { mode, rgb, amount } => {
                let amount = r::TINT_AMOUNT.fit(amount);
                if amount == 0.0 {
                    return None;
                }
                let tinted = match mode {
                    // The sepia matrix of W3C "Filter Effects Module Level 1".
                    TintMode::Sepia => [
                        [0.393, 0.769, 0.189],
                        [0.349, 0.686, 0.168],
                        [0.272, 0.534, 0.131],
                    ],
                    // Each channel of the colour times the luminance (ITU-R BT.709).
                    TintMode::Colour => rgb.map(|c| {
                        let c = r::TINT_CHANNEL.fit(c);
                        [0.2126 * c, 0.7152 * c, 0.0722 * c]
                    }),
                };
                let mut matrix = IDENTITY;
                for (row, to) in matrix.iter_mut().zip(tinted) {
                    for (v, t) in row.iter_mut().zip(to) {
                        *v += (t - *v) * amount;
                    }
                }
                Some(affine(matrix, [1.0; 3], 0.0))
            }
            Self::Invert { min, max } => {
                let (min, max) = (r::INVERT_MIN.fit(min), r::INVERT_MAX.fit(max));
                (min != 0.0 || max != 1.0).then(|| affine(IDENTITY, [max - min; 3], min))
            }
            Self::Temperature { kelvin } => {
                let kelvin = r::TEMPERATURE.fit(kelvin);
                if kelvin == NEUTRAL_KELVIN {
                    return None;
                }
                let mut gains = white(kelvin);
                for (g, n) in gains.iter_mut().zip(white(NEUTRAL_KELVIN)) {
                    *g /= n;
                }
                Some(affine(IDENTITY, gains, 0.0))
            }
            Self::Key {
                screen,
                threshold,
                softness,
                spill,
            } => {
                let threshold = r::KEY_THRESHOLD.fit(threshold);
                let softness = r::KEY_SOFTNESS.fit(softness);
                let spill = r::KEY_SPILL.fit(spill);
                // No channel stands more than 1 above another.
                (threshold < 1.0 || spill > 0.0).then(|| OpBytes {
                    head: [
                        KEY,
                        if screen == Screen::Blue { 1.0 } else { 0.0 },
                        threshold as f32,
                        softness as f32,
                    ],
                    a: [spill as f32, 0.0, 0.0, 0.0],
                    ..OpBytes::default()
                })
            }
            Self::Shutter {
                shape,
                left,
                right,
                top,
                bottom,
                softness,
            } => {
                let sides = [left, right, top, bottom].map(|v| r::SHUTTER_SIDE.fit(v));
                let softness = r::SHUTTER_SOFTNESS.fit(softness);
                let whole = shape == Shape::Rectangle && softness == 0.0 && sides == [0.0; 4];
                (!whole).then(|| OpBytes {
                    head: [
                        SHUTTER,
                        if shape == Shape::Ellipse { 1.0 } else { 0.0 },
                        softness as f32,
                        0.0,
                    ],
                    a: sides.map(|v| v as f32),
                    ..OpBytes::default()
                })
            }
            Self::Blur { .. } | Self::Sharpen { .. } | Self::Bloom { .. } | Self::Shadow { .. } => {
                None
            }
        }
    }

    /// The effect of a pixel's surroundings it is, fitted; `None` at its neutral values.
    fn area(self) -> Option<Area> {
        use ranges as r;
        match self {
            Self::Blur { shape, radius } => {
                let radius = r::BLUR_RADIUS.fit(radius);
                (radius > 0.0).then_some(Area::Blur { shape, radius })
            }
            Self::Sharpen { amount, radius } => {
                let (amount, radius) =
                    (r::SHARPEN_AMOUNT.fit(amount), r::SHARPEN_RADIUS.fit(radius));
                (amount > 0.0 && radius > 0.0).then_some(Area::Sharpen { amount, radius })
            }
            Self::Bloom { intensity, radius } => {
                let intensity = r::BLOOM_INTENSITY.fit(intensity);
                let radius = r::BLOOM_RADIUS.fit(radius);
                (intensity > 0.0).then_some(Area::Bloom { intensity, radius })
            }
            Self::Shadow {
                distance,
                angle,
                blur,
                opacity,
            } => {
                let distance = r::SHADOW_DISTANCE.fit(distance);
                let (sin, cos) = r::SHADOW_ANGLE.fit(angle).to_radians().sin_cos();
                let opacity = r::SHADOW_OPACITY.fit(opacity);
                (opacity > 0.0).then_some(Area::Shadow {
                    offset: [distance * cos, -distance * sin],
                    blur: r::SHADOW_BLUR.fit(blur),
                    opacity,
                })
            }
            _ => None,
        }
    }

    /// The pixels of the picture it may want free for what it spills, on two opposite sides
    /// together, whatever its values; `None` for an effect of single pixels. A wide blur is as
    /// good on a picture halved, which takes less.
    fn room(self) -> Option<f32> {
        use ranges as r;
        match self {
            Self::Blur { .. } => Some(256.0),
            Self::Sharpen { .. } => Some(0.0),
            Self::Bloom { .. } => Some((r::BLOOM_RADIUS.max * 6.0) as f32 + 8.0),
            Self::Shadow { .. } => Some((r::SHADOW_BLUR.max * 6.0) as f32 + 8.0),
            _ => None,
        }
    }
}

/// A picture's effects and blend mode, packed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Chain {
    bytes: ChainBytes,
    /// The effects of a pixel's surroundings in order, each with how many operations come before.
    areas: Areas,
    /// The room its effects of a pixel's surroundings keep free ([`Effect::room`]), those at
    /// their neutral values too; `None` without any.
    room: Option<f32>,
    /// One of them shows the picture itself, not only a blur of it.
    keeps: bool,
    sharpens: bool,
}

impl Chain {
    /// The first [`MAX_EFFECTS`] of `effects` (those switched on, in list order) with `mode`.
    pub fn new(effects: &[Effect], mode: BlendMode) -> Self {
        let mut out = Self::default();
        out.bytes.mode = f32::from(mode as u8);
        let (mut ops, mut areas) = (out.bytes.ops.iter_mut(), out.areas.iter_mut());
        let mut count = 0u8;
        for effect in effects.iter().take(MAX_EFFECTS) {
            if let Some(room) = effect.room() {
                out.room = Some(out.room.unwrap_or(0.0) + room);
                out.keeps |= !matches!(effect, Effect::Blur { .. });
                out.sharpens |= matches!(effect, Effect::Sharpen { .. });
            }
            if let Some(op) = effect.op()
                && let Some(slot) = ops.next()
            {
                *slot = op;
                count += 1;
            }
            if let Some(area) = effect.area()
                && let Some(slot) = areas.next()
            {
                *slot = Some((count, area));
            }
        }
        out.bytes.count = f32::from(count);
        out
    }

    /// Whether it changes nothing: the plain draw is to be used.
    pub fn is_plain(&self) -> bool {
        self.bytes.count == 0.0 && self.bytes.mode == 0.0 && !self.has_areas()
    }

    /// Whether an effect of it reads a pixel's surroundings, with its values as they are.
    pub fn has_areas(&self) -> bool {
        self.areas.first().is_some_and(Option::is_some)
    }

    /// Whether it has such an effect whatever its values: textures are kept for its passes.
    pub fn needs_room(&self) -> bool {
        self.room.is_some()
    }

    /// The same without those effects.
    pub fn without_areas(self) -> Self {
        Self {
            bytes: self.bytes,
            ..Self::default()
        }
    }

    /// The same without what `shed` leaves out ([`Shed`] has the rule).
    pub fn shed(self, shed: Shed) -> Self {
        match shed {
            Shed::Nothing => self,
            Shed::Areas => self.without_areas(),
            Shed::Blend if self.costs(Shed::Blend) => self.without_areas().unblended(),
            Shed::Blend => self.without_areas(),
        }
    }

    /// Whether it has, with its values as they are, what `kind` alone leaves out.
    pub fn costs(&self, kind: Shed) -> bool {
        match kind {
            Shed::Nothing => false,
            Shed::Areas => self.has_areas(),
            Shed::Blend => (BlendMode::ALL.iter())
                .any(|mode| mode.only_brightens() && self.bytes.mode == f32::from(*mode as u8)),
        }
    }

    pub(super) fn areas(&self) -> Vec<(usize, Area)> {
        let all = self.areas.iter().flatten();
        all.map(|(before, area)| (usize::from(*before), *area))
            .collect()
    }

    pub(super) fn spill(&self) -> f32 {
        self.room.unwrap_or(0.0)
    }

    pub(super) fn keeps_its_picture(&self) -> bool {
        self.keeps
    }

    pub(super) fn sharpens(&self) -> bool {
        self.sharpens
    }

    /// Its operations from number `from` up to `to`, blended as Normal.
    pub(super) fn ops(&self, from: usize, to: usize) -> ChainBytes {
        let mut out = ChainBytes::default();
        let ops = self.bytes.ops.get(from..to).unwrap_or(&[]);
        for (slot, op) in out.ops.iter_mut().zip(ops) {
            *slot = *op;
        }
        out.count = ops.len() as f32;
        out
    }

    /// What is left of it after its first `done` operations and all that reads a pixel's
    /// surroundings, for a picture at `place` in its texture.
    pub(super) fn after(&self, done: usize, place: [f32; 4]) -> Self {
        let bytes = ChainBytes {
            mode: self.bytes.mode,
            place,
            ..self.ops(done, self.bytes.count as usize)
        };
        Self {
            bytes,
            ..Self::default()
        }
    }

    /// The same for a picture that fills its texture.
    #[cfg(test)]
    pub fn as_if_whole(mut self) -> Self {
        self.bytes.place = ChainBytes::default().place;
        self
    }

    #[cfg(test)]
    pub(super) fn packed(bytes: ChainBytes) -> Self {
        Self {
            bytes,
            ..Self::default()
        }
    }

    /// Whether it blends with what is below other than by the usual "over".
    pub fn blends(&self) -> bool {
        self.bytes.mode != 0.0
    }

    /// The same effects, blended as Normal.
    pub fn unblended(mut self) -> Self {
        self.bytes.mode = 0.0;
        self
    }

    /// The bytes for the shader, with the copy of what is below beginning at `origin` (target
    /// pixels from the top left).
    pub fn bytes(&self, origin: [f32; 2]) -> ChainBytes {
        ChainBytes {
            origin,
            ..self.bytes
        }
    }

    /// What the effects make of `pixel` (premultiplied RGBA) at `uv` (fractions of the whole
    /// picture from its top left). With no operation, the pixel itself.
    pub fn apply(&self, pixel: [f32; 4], uv: [f32; 2]) -> [f32; 4] {
        if self.bytes.count == 0.0 {
            return pixel;
        }
        let [r, g, b, a] = pixel;
        let mut c = if a > 0.0 {
            [unit(r / a), unit(g / a), unit(b / a), unit(a)]
        } else {
            [0.0; 4]
        };
        for op in self.bytes.ops.iter().take(self.bytes.count as usize) {
            c = op.apply(c, uv);
        }
        let [r, g, b, a] = c;
        [r * a, g * a, b * a, a]
    }
}

#[cfg(test)]
impl ChainBytes {
    /// The place `uv` of a texture as fractions of the picture in it.
    pub(super) fn whole(&self, [u, v]: [f32; 2]) -> [f32; 2] {
        let [x, y, w, h] = self.place;
        [(u - x) / w, (v - y) / h]
    }
}

/// How much shows `inside` a soft edge `softness` wide.
fn soft(inside: f32, softness: f32) -> f32 {
    if softness > 0.0 {
        unit(inside / softness)
    } else if inside >= 0.0 {
        1.0
    } else {
        0.0
    }
}

fn shutter([x, y]: [f32; 2], shape: f32, softness: f32, [l, r, t, b]: [f32; 4]) -> f32 {
    let (right, bottom) = (1.0 - r, 1.0 - b);
    if right <= l || bottom <= t {
        return 0.0;
    }
    if shape < 0.5 {
        return soft(x - l, softness)
            * soft(right - x, softness)
            * soft(y - t, softness)
            * soft(bottom - y, softness);
    }
    let (half_w, half_h) = ((right - l) * 0.5, (bottom - t) * 0.5);
    let dx = (x - (l + right) * 0.5) / half_w;
    let dy = (y - (t + bottom) * 0.5) / half_h;
    soft((1.0 - dx.hypot(dy)) * half_w.min(half_h), softness)
}

impl OpBytes {
    /// The operation on straight RGBA.
    fn apply(&self, [r, g, b, a]: [f32; 4], uv: [f32; 2]) -> [f32; 4] {
        let [code, p, q, s] = self.head;
        if code == AFFINE {
            let [[.., mr], [.., mg], [.., mb]] = [self.a, self.b, self.c];
            let v = [r * mr + p, g * mg + q, b * mb + s];
            let [x, y, z] = v;
            let row = |[i, j, k, _]: [f32; 4]| unit(i * x + j * y + k * z);
            [row(self.a), row(self.b), row(self.c), a]
        } else if code == POWER {
            let raise = |v: f32| if v <= 0.0 { 0.0 } else { unit(v.powf(p)) };
            [raise(r), raise(g), raise(b), a]
        } else if code == KEY {
            let blue = p > 0.5;
            let (screen, others) = if blue { (b, r.max(g)) } else { (g, r.max(b)) };
            let [spill, ..] = self.a;
            let alpha = a * soft(q + s - (screen - others), s);
            let off = (screen - others).max(0.0) * spill;
            if blue {
                [r, g, b - off, alpha]
            } else {
                [r, g - off, b, alpha]
            }
        } else if code == SHUTTER {
            [r, g, b, a * shutter(uv, p, q, self.a)]
        } else {
            [r, g, b, a]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MID: [f32; 2] = [0.5, 0.5];

    fn one(effect: Effect) -> Chain {
        Chain::new(&[effect], BlendMode::Normal)
    }

    fn close(got: [f32; 4], want: [f32; 4]) -> bool {
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 2e-3)
    }

    /// Every effect with each of its numbers at `value(its range)`.
    fn every(value: impl Fn(Range) -> f64) -> Vec<Effect> {
        use ranges as r;
        let mut out = vec![
            Effect::Colour {
                brightness: value(r::BRIGHTNESS),
                contrast: value(r::CONTRAST),
                hue: value(r::HUE),
                saturation: value(r::SATURATION),
            },
            Effect::Exposure {
                stops: value(r::EXPOSURE),
            },
            Effect::Gamma {
                power: value(r::GAMMA),
            },
            Effect::Invert {
                min: value(r::INVERT_MIN),
                max: value(r::INVERT_MAX),
            },
            Effect::Temperature {
                kelvin: value(r::TEMPERATURE),
            },
        ];
        for mode in [TintMode::Sepia, TintMode::Colour] {
            out.push(Effect::Tint {
                mode,
                rgb: [value(r::TINT_CHANNEL); 3],
                amount: value(r::TINT_AMOUNT),
            });
        }
        for screen in [Screen::Green, Screen::Blue] {
            out.push(Effect::Key {
                screen,
                threshold: value(r::KEY_THRESHOLD),
                softness: value(r::KEY_SOFTNESS),
                spill: value(r::KEY_SPILL),
            });
        }
        for shape in [Shape::Rectangle, Shape::Ellipse] {
            out.push(Effect::Shutter {
                shape,
                left: value(r::SHUTTER_SIDE),
                right: value(r::SHUTTER_SIDE),
                top: value(r::SHUTTER_SIDE),
                bottom: value(r::SHUTTER_SIDE),
                softness: value(r::SHUTTER_SOFTNESS),
            });
        }
        out
    }

    #[test]
    fn neutral_effects_leave_a_pixel_bit_for_bit() {
        // An ellipse cuts the corners whatever its numbers.
        let neutral: Vec<Effect> = (every(|r| r.neutral).into_iter())
            .filter(|e| {
                !matches!(
                    e,
                    Effect::Shutter {
                        shape: Shape::Ellipse,
                        ..
                    }
                )
            })
            .collect();
        for effect in neutral {
            let chain = one(effect);
            assert!(chain.is_plain(), "{effect:?}");
            let pixel = [0.1, 0.2, 0.3, 0.7];
            let out = chain.apply(pixel, [0.0, 1.0]);
            assert_eq!(out.map(f32::to_bits), pixel.map(f32::to_bits));
        }
    }

    #[test]
    fn every_extreme_and_hostile_value_gives_a_colour() {
        let picks: [fn(Range) -> f64; 5] = [
            |r| r.min,
            |r| r.max,
            |_| f64::NAN,
            |_| f64::INFINITY,
            |_| f64::NEG_INFINITY,
        ];
        let pixels = [
            [0.0; 4],
            [1.0; 4],
            [0.0, 0.0, 0.0, 1.0],
            // Colour above its alpha, and alpha without colour.
            [1.0, 1.0, 1.0, 1e-30],
            [0.0, 1.0, 0.0, 0.5],
            [f32::NAN, f32::INFINITY, -1.0, f32::NAN],
        ];
        for pick in picks {
            for effect in every(pick) {
                for pixel in pixels {
                    for uv in [[0.0, 0.0], MID, [1.0, 1.0]] {
                        let out = one(effect).apply(pixel, uv);
                        if one(effect).is_plain() {
                            continue;
                        }
                        assert!(
                            out.iter().all(|v| (0.0..=1.0).contains(v)),
                            "{effect:?} {pixel:?}: {out:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn values_past_a_range_are_the_range_end() {
        let at = |stops| one(Effect::Exposure { stops });
        assert_eq!(at(1000.0), at(ranges::EXPOSURE.max));
        assert_eq!(at(f64::NAN), at(0.0));
        let gamma = |power| one(Effect::Gamma { power });
        assert_eq!(gamma(0.0), gamma(ranges::GAMMA.min));
    }

    #[test]
    fn the_colour_effects_give_their_hand_worked_colours() {
        let pixel = [0.75, 0.5, 0.25, 1.0];
        let colour = |brightness, contrast, hue, saturation| Effect::Colour {
            brightness,
            contrast,
            hue,
            saturation,
        };
        // Luma by the filter weights: 0.213 x .75 + 0.715 x .5 + 0.072 x .25 = 0.53525.
        let cases = [
            (colour(0.25, 1.0, 0.0, 1.0), [1.0, 0.75, 0.5]),
            (colour(0.0, 2.0, 0.0, 1.0), [1.0, 0.5, 0.0]),
            // Contrast first, then brightness.
            (colour(0.25, 0.5, 0.0, 1.0), [0.875, 0.75, 0.625]),
            (colour(0.0, 1.0, 0.0, 0.0), [0.535_25; 3]),
            // Half a turn mirrors each channel about the luma, twice over.
            (colour(0.0, 1.0, 180.0, 1.0), [0.3205, 0.5705, 0.8205]),
            (Effect::Exposure { stops: -1.0 }, [0.375, 0.25, 0.125]),
            (Effect::Gamma { power: 2.0 }, [0.5625, 0.25, 0.0625]),
            (Effect::Invert { min: 1.0, max: 0.0 }, [0.25, 0.5, 0.75]),
            (Effect::Invert { min: 0.5, max: 1.0 }, [0.875, 0.75, 0.625]),
            (
                Effect::Tint {
                    mode: TintMode::Sepia,
                    rgb: [1.0; 3],
                    amount: 1.0,
                },
                [0.7265, 0.646_75, 0.503_75],
            ),
            // BT.709 luma 0.535; half of red-only.
            (
                Effect::Tint {
                    mode: TintMode::Colour,
                    rgb: [1.0, 0.0, 0.0],
                    amount: 0.5,
                },
                [0.6425, 0.25, 0.125],
            ),
        ];
        for (effect, [r, g, b]) in cases {
            let got = one(effect).apply(pixel, MID);
            assert!(close(got, [r, g, b, 1.0]), "{effect:?}: {got:?}");
        }
        // Straight colour is changed, not the premultiplied one.
        let half = one(Effect::Invert { min: 1.0, max: 0.0 }).apply([0.5, 0.0, 0.0, 0.5], MID);
        assert!(close(half, [0.0, 0.5, 0.5, 0.5]), "{half:?}");
    }

    #[test]
    fn a_warmer_light_lifts_red_and_a_cooler_one_blue() {
        let grey = [0.5, 0.5, 0.5, 1.0];
        let [r, _, b, _] = one(Effect::Temperature { kelvin: 4000.0 }).apply(grey, MID);
        assert!(r > 0.55 && b < 0.45, "{r} {b}");
        let [r, _, b, _] = one(Effect::Temperature { kelvin: 10_000.0 }).apply(grey, MID);
        assert!(r < 0.48 && b > 0.53, "{r} {b}");
        // The formula at its own white is that white: no step beside neutral.
        let beside = one(Effect::Temperature { kelvin: 6505.0 }).apply(grey, MID);
        assert!(close(beside, grey), "{beside:?}");
        for (got, want) in white(NEUTRAL_KELVIN).iter().zip([1.0; 3]) {
            assert!((got - want).abs() < 2e-3, "{got}");
        }
    }

    #[test]
    fn a_key_takes_the_screen_out_without_a_rim() {
        let key = one(Effect::Key {
            screen: Screen::Green,
            threshold: 0.2,
            softness: 0.4,
            spill: 1.0,
        });
        assert_eq!(key.apply([0.0, 1.0, 0.0, 1.0], MID), [0.0; 4]);
        // Green 0.4 above the rest is half way through the soft edge: the colour left is the
        // despilled grey, premultiplied by 0.5.
        let edge = key.apply([0.5, 0.9, 0.5, 1.0], MID);
        assert!(close(edge, [0.25, 0.25, 0.25, 0.5]), "{edge:?}");
        let skin = [0.8, 0.6, 0.5, 1.0];
        assert!(close(key.apply(skin, MID), skin));
        let blue = one(Effect::Key {
            screen: Screen::Blue,
            threshold: 0.2,
            softness: 0.0,
            spill: 0.0,
        });
        assert_eq!(blue.apply([0.0, 0.0, 1.0, 1.0], MID), [0.0; 4]);
        assert_eq!(blue.apply([0.0, 1.0, 0.0, 1.0], MID), [0.0, 1.0, 0.0, 1.0]);
    }

    /// Of effects of single pixels and blend modes, nothing goes that leaves a colour brighter than it
    /// was, over whatever is below.
    #[test]
    fn what_is_shed_never_makes_a_picture_brighter() {
        let dark = Effect::Colour {
            brightness: -1.0,
            contrast: 1.0,
            hue: 0.0,
            saturation: 1.0,
        };
        let lists = [
            vec![dark],
            vec![Effect::Exposure { stops: -10.0 }],
            vec![Effect::Gamma { power: 9.0 }],
            vec![Effect::Invert { min: 1.0, max: 0.0 }],
            vec![
                Effect::Exposure { stops: 2.0 },
                Effect::Invert { min: 1.0, max: 0.0 },
            ],
            vec![Effect::Tint {
                mode: TintMode::Colour,
                rgb: [0.0; 3],
                amount: 1.0,
            }],
        ];
        let steps = [0.0f32, 0.3, 0.8, 1.0];
        let colours: Vec<[f32; 3]> = (steps.iter())
            .flat_map(|r| steps.iter().flat_map(move |g| steps.map(|b| [*r, *g, b])))
            .collect();
        for mode in BlendMode::ALL {
            for list in &lists {
                let whole = Chain::new(list, mode);
                let shed = whole.shed(Shed::Blend);
                let left = if shed.blends() {
                    mode
                } else {
                    BlendMode::Normal
                };
                for [r, g, b] in &colours {
                    let pixel = [*r, *g, *b, 1.0];
                    let (was, now) = (whole.apply(pixel, MID), shed.apply(pixel, MID));
                    for below in &colours {
                        let was = mode.composite(*below, was, 1.0);
                        let now = left.composite(*below, now, 1.0);
                        let brighter = now.iter().zip(was).any(|(n, w)| *n > w + 1e-4);
                        assert!(!brighter, "{mode:?} {list:?}: {was:?}, then {now:?}");
                    }
                }
            }
        }
    }

    /// Every effect of single pixels stays, whatever it is and wherever it is in the list.
    #[test]
    fn what_is_shed_leaves_every_effect_of_single_pixels() {
        let key = Effect::Key {
            screen: Screen::Green,
            threshold: 0.2,
            softness: 0.1,
            spill: 1.0,
        };
        let shutter = Effect::Shutter {
            shape: Shape::Rectangle,
            left: 0.5,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
            softness: 0.0,
        };
        let lift = Effect::Gamma { power: 0.5 };
        let blur = Effect::Blur {
            shape: BlurShape::Box,
            radius: 5.0,
        };
        for (mode, left) in [
            (BlendMode::Add, BlendMode::Normal),
            (BlendMode::Multiply, BlendMode::Multiply),
        ] {
            let whole = Chain::new(&[lift, blur, key, blur, shutter], mode);
            assert_eq!(whole.shed(Shed::Nothing), whole);
            let areas = whole.shed(Shed::Areas);
            assert_eq!(areas, Chain::new(&[lift, key, shutter], mode));
            assert!(!areas.costs(Shed::Areas) && !areas.needs_room());
            let all = whole.shed(Shed::Blend);
            assert_eq!(all, Chain::new(&[lift, key, shutter], left));
            assert!(!all.costs(Shed::Blend));
        }
    }

    #[test]
    fn a_shutter_cuts_in_picture_fractions() {
        let shutter = |shape, left, softness| {
            one(Effect::Shutter {
                shape,
                left,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
                softness,
            })
        };
        let alpha = |chain: Chain, uv| chain.apply([1.0; 4], uv)[3];
        let hard = shutter(Shape::Rectangle, 0.25, 0.0);
        assert_eq!(alpha(hard, [0.2, 0.5]), 0.0);
        assert_eq!(alpha(hard, [0.3, 0.5]), 1.0);
        let soft = shutter(Shape::Rectangle, 0.2, 0.2);
        assert!((alpha(soft, [0.3, 0.5]) - 0.5).abs() < 1e-5);
        assert_eq!(alpha(soft, [0.5, 0.5]), 1.0);
        let oval = shutter(Shape::Ellipse, 0.0, 0.0);
        assert_eq!(alpha(oval, [0.05, 0.05]), 0.0);
        assert_eq!(alpha(oval, [0.05, 0.5]), 1.0);
        assert_eq!(alpha(shutter(Shape::Rectangle, 1.0, 0.5), MID), 0.0);
    }

    #[test]
    fn effects_run_in_list_order_and_at_most_eight() {
        let up = Effect::Exposure { stops: 1.0 };
        let invert = Effect::Invert { min: 1.0, max: 0.0 };
        let pixel = [0.25, 0.25, 0.25, 1.0];
        let run = |list: &[Effect]| Chain::new(list, BlendMode::Normal).apply(pixel, MID)[0];
        assert_eq!(run(&[up, invert]), 0.5);
        assert_eq!(run(&[invert, up]), 1.0);
        let many = [invert; 9];
        assert_eq!(run(&many), run(&many[..8]));
    }

    #[test]
    fn a_very_dark_value_comes_back_through_two_gammas() {
        let gamma = |power| Effect::Gamma { power };
        let chain = Chain::new(&[gamma(10.0), gamma(0.1)], BlendMode::Normal);
        let got = chain.apply([0.0625, 0.25, 1.0, 1.0], MID);
        assert!(close(got, [0.0625, 0.25, 1.0, 1.0]), "{got:?}");
    }

    #[test]
    fn a_quarter_turn_of_hue_goes_one_way() {
        let turn = one(Effect::Colour {
            brightness: 0.0,
            contrast: 1.0,
            hue: 90.0,
            saturation: 1.0,
        });
        let got = turn.apply([0.75, 0.5, 0.25, 1.0], MID);
        assert!(close(got, [0.25, 0.641_75, 0.3205, 1.0]), "{got:?}");
    }

    #[test]
    fn a_key_of_spill_alone_takes_colour_and_no_picture() {
        let key = one(Effect::Key {
            screen: Screen::Green,
            threshold: 1.0,
            softness: 0.0,
            spill: 0.5,
        });
        let got = key.apply([0.2, 0.8, 0.4, 1.0], MID);
        assert!(close(got, [0.2, 0.6, 0.4, 1.0]), "{got:?}");
    }

    /// 0.05 of the height in from the top of an ellipse's middle is a tenth of its half
    /// height inside: a quarter of the way across a 0.2 soft edge.
    #[test]
    fn an_ellipse_has_a_soft_edge() {
        let oval = one(Effect::Shutter {
            shape: Shape::Ellipse,
            left: 0.0,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
            softness: 0.2,
        });
        let alpha = oval.apply([1.0; 4], [0.5, 0.05])[3];
        assert!((alpha - 0.25).abs() < 1e-5, "{alpha}");
    }

    /// Worked from the two published polynomials, each on its side of 7000 K (at 25 000 K
    /// the CIE table has 0.2499).
    #[test]
    fn daylight_follows_each_polynomial_on_its_side_of_7000_k() {
        for (kelvin, x) in [
            (4000.0, 0.382_344),
            (5000.0, 0.345_741),
            (10_000.0, 0.278_800),
            (25_000.0, 0.249_854),
        ] {
            let got = daylight_x(kelvin);
            assert!((got - x).abs() < 2e-5, "{kelvin}: {got}");
        }
    }

    #[test]
    fn the_bytes_carry_where_the_copy_of_what_is_below_begins() {
        let chain = Chain::new(&[], BlendMode::Multiply);
        let bytes = chain.bytes([3.0, 4.0]);
        assert_eq!(bytes.origin, [3.0, 4.0]);
        assert_eq!(chain.bytes([0.0; 2]).origin, [0.0; 2]);
        assert_eq!((bytes.mode, bytes.count), (2.0, 0.0));
    }

    #[test]
    fn a_blend_mode_alone_is_not_plain() {
        assert!(Chain::new(&[], BlendMode::Normal).is_plain());
        let blended = Chain::new(&[], BlendMode::Multiply);
        assert!(!blended.is_plain() && blended.blends());
        assert!(blended.unblended().is_plain());
    }
}
