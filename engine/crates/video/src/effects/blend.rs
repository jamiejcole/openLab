// SPDX-License-Identifier: GPL-3.0-or-later

//! The blend modes. The compositing rule and the formulas of Normal, Darken, Multiply, Color
//! Burn, Lighten, Screen, Color Dodge, Overlay, Soft Light, Hard Light, Difference,
//! Exclusion, Hue, Saturation, Color and Luminosity are those of W3C "Compositing and
//! Blending Level 1" (also in ISO 32000); Add, Subtract, Divide, Linear Burn, Linear Light,
//! Vivid Light, Pin Light and Hard Mix are the usual image-editing definitions.

/// How a picture combines with what is below it. The numbers are the shader's `MODE_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    #[default]
    Normal = 0,
    Darken = 1,
    Multiply = 2,
    ColorBurn = 3,
    LinearBurn = 4,
    Lighten = 5,
    Screen = 6,
    ColorDodge = 7,
    Add = 8,
    Overlay = 9,
    SoftLight = 10,
    HardLight = 11,
    VividLight = 12,
    LinearLight = 13,
    PinLight = 14,
    HardMix = 15,
    Difference = 16,
    Exclusion = 17,
    Subtract = 18,
    Divide = 19,
    Hue = 20,
    Saturation = 21,
    Color = 22,
    Luminosity = 23,
}

impl BlendMode {
    /// Every mode, in menu order (their numbers' order).
    pub const ALL: [Self; 24] = [
        Self::Normal,
        Self::Darken,
        Self::Multiply,
        Self::ColorBurn,
        Self::LinearBurn,
        Self::Lighten,
        Self::Screen,
        Self::ColorDodge,
        Self::Add,
        Self::Overlay,
        Self::SoftLight,
        Self::HardLight,
        Self::VividLight,
        Self::LinearLight,
        Self::PinLight,
        Self::HardMix,
        Self::Difference,
        Self::Exclusion,
        Self::Subtract,
        Self::Divide,
        Self::Hue,
        Self::Saturation,
        Self::Color,
        Self::Luminosity,
    ];

    /// Whether its result is never darker than the picture itself, whatever is below: drawn as
    /// Normal instead, no colour is brighter than it was.
    pub fn only_brightens(self) -> bool {
        matches!(self, Self::Lighten | Self::Screen | Self::Add)
    }

    /// What the mode makes of source colour `s` over backdrop `b` (both straight, 0 to 1).
    pub fn blend(self, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
        let (b, s) = (b.map(unit), s.map(unit));
        match self {
            Self::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
            Self::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
            Self::Color => set_lum(s, lum(b)),
            Self::Luminosity => set_lum(b, lum(s)),
            _ => {
                let ([br, bg, bb], [sr, sg, sb]) = (b, s);
                [
                    self.channel(br, sr),
                    self.channel(bg, sg),
                    self.channel(bb, sb),
                ]
            }
        }
    }

    /// The colour of the target after a `cue` pixel (premultiplied RGBA) at `opacity` is drawn
    /// over the opaque colour `below`: `below + (B(below, cue) - below) x alpha x opacity`.
    pub fn composite(self, below: [f32; 3], cue: [f32; 4], opacity: f32) -> [f32; 3] {
        let [r, g, b, alpha] = cue;
        let opacity = unit(opacity);
        let a = unit(alpha) * opacity;
        // What the shader hands to the target's premultiplied "over".
        let src = if self == Self::Normal {
            [r * opacity, g * opacity, b * opacity]
        } else {
            let straight = if alpha > 0.0 {
                [r / alpha, g / alpha, b / alpha]
            } else {
                [0.0; 3]
            };
            self.blend(below, straight).map(|v| v * a)
        };
        let mut out = src;
        for (o, under) in out.iter_mut().zip(below) {
            *o += under * (1.0 - a);
        }
        out
    }

    fn channel(self, b: f32, s: f32) -> f32 {
        match self {
            Self::Darken => b.min(s),
            Self::Multiply => b * s,
            Self::ColorBurn => color_burn(b, s),
            Self::LinearBurn => (b + s - 1.0).max(0.0),
            Self::Lighten => b.max(s),
            Self::Screen => b + s - b * s,
            Self::ColorDodge => color_dodge(b, s),
            Self::Add => (b + s).min(1.0),
            Self::Overlay => hard_light(s, b),
            Self::SoftLight => soft_light(b, s),
            Self::HardLight => hard_light(b, s),
            Self::VividLight if s <= 0.5 => color_burn(b, 2.0 * s),
            Self::VividLight => color_dodge(b, 2.0 * s - 1.0),
            Self::LinearLight => unit(b + 2.0 * s - 1.0),
            Self::PinLight if s <= 0.5 => b.min(2.0 * s),
            Self::PinLight => b.max(2.0 * s - 1.0),
            Self::HardMix if b + s >= 1.0 => 1.0,
            Self::HardMix => 0.0,
            Self::Difference => (b - s).abs(),
            Self::Exclusion => b + s - 2.0 * b * s,
            Self::Subtract => (b - s).max(0.0),
            Self::Divide if s <= 0.0 => {
                if b <= 0.0 {
                    0.0
                } else {
                    1.0
                }
            }
            Self::Divide => (b / s).min(1.0),
            // Normal; the four whole-colour modes never come here.
            _ => s,
        }
    }
}

/// `v` from 0 to 1; 0 for what is not a number.
pub(super) fn unit(v: f32) -> f32 {
    // `max` first: it drops a NaN, which `clamp` would keep.
    #[allow(clippy::manual_clamp)]
    v.max(0.0).min(1.0)
}

fn color_dodge(b: f32, s: f32) -> f32 {
    if b <= 0.0 {
        0.0
    } else if s >= 1.0 {
        1.0
    } else {
        (b / (1.0 - s)).min(1.0)
    }
}

fn color_burn(b: f32, s: f32) -> f32 {
    if b >= 1.0 {
        1.0
    } else if s <= 0.0 {
        0.0
    } else {
        1.0 - ((1.0 - b) / s).min(1.0)
    }
}

fn hard_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b * (2.0 * s)
    } else {
        let t = 2.0 * s - 1.0;
        b + t - b * t
    }
}

fn soft_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        return b - (1.0 - 2.0 * s) * b * (1.0 - b);
    }
    let d = if b <= 0.25 {
        ((16.0 * b - 12.0) * b + 4.0) * b
    } else {
        b.sqrt()
    };
    b + (2.0 * s - 1.0) * (d - b)
}

fn lum([r, g, b]: [f32; 3]) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

fn least(c: [f32; 3]) -> f32 {
    c.into_iter().fold(f32::INFINITY, f32::min)
}

fn most(c: [f32; 3]) -> f32 {
    c.into_iter().fold(f32::NEG_INFINITY, f32::max)
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let shift = l - lum(c);
    let mut out = c.map(|v| v + shift);
    let now = lum(out);
    let (low, high) = (least(out), most(out));
    if low < 0.0 && now - low > 0.0 {
        out = out.map(|v| now + (v - now) * (now / (now - low)));
    }
    if high > 1.0 && high - now > 0.0 {
        out = out.map(|v| now + (v - now) * ((1.0 - now) / (high - now)));
    }
    out.map(unit)
}

fn sat(c: [f32; 3]) -> f32 {
    most(c) - least(c)
}

/// Channels closer than this are grey (the shader's `GREY`).
pub(super) const GREY: f32 = 0.0001;

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let (low, high) = (least(c), most(c));
    if high - low > GREY {
        c.map(|v| (v - low) * (s / (high - low)))
    } else {
        [0.0; 3]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(got: [f32; 3], want: [f32; 3]) -> bool {
        got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-4)
    }

    /// Each mode on one backdrop and source, worked out by hand. The backdrop is (0.8, 0.4,
    /// 0.2) and the source (0.2, 0.6, 0.9).
    #[test]
    fn each_mode_gives_its_hand_worked_colour() {
        let (b, s) = ([0.8, 0.4, 0.2], [0.2, 0.6, 0.9]);
        use BlendMode as M;
        let want = [
            (M::Normal, s),
            (M::Darken, [0.2, 0.4, 0.2]),
            (M::Multiply, [0.16, 0.24, 0.18]),
            (M::ColorBurn, [0.0, 0.0, 0.111_111]),
            (M::LinearBurn, [0.0, 0.0, 0.1]),
            (M::Lighten, [0.8, 0.6, 0.9]),
            (M::Screen, [0.84, 0.76, 0.92]),
            (M::ColorDodge, [1.0, 1.0, 1.0]),
            (M::Add, [1.0, 1.0, 1.0]),
            (M::Overlay, [0.68, 0.48, 0.36]),
            (M::SoftLight, [0.704, 0.446_491, 0.3984]),
            (M::HardLight, [0.32, 0.52, 0.84]),
            (M::VividLight, [0.5, 0.5, 1.0]),
            (M::LinearLight, [0.2, 0.6, 1.0]),
            (M::PinLight, [0.4, 0.4, 0.8]),
            (M::HardMix, [1.0, 1.0, 1.0]),
            (M::Difference, [0.6, 0.2, 0.7]),
            (M::Exclusion, [0.68, 0.52, 0.74]),
            (M::Subtract, [0.6, 0.0, 0.0]),
            (M::Divide, [1.0, 0.666_667, 0.222_222]),
            // Lum(b) = 0.498, Lum(s) = 0.513; Sat(b) = 0.6, Sat(s) = 0.7.
            (M::Hue, [0.229_714, 0.572_571, 0.829_714]),
            (M::Saturation, [0.850_333, 0.383_667, 0.150_333]),
            (M::Color, [0.185, 0.585, 0.885]),
            (M::Luminosity, [0.815, 0.415, 0.215]),
        ];
        assert_eq!(want.map(|(m, _)| m), BlendMode::ALL);
        for (mode, want) in want {
            let got = mode.blend(b, s);
            assert!(close(got, want), "{mode:?}: {got:?}, not {want:?}");
        }
    }

    /// A grey an effect's arithmetic left a hair off has no hue to give.
    #[test]
    fn a_source_a_rounding_step_from_grey_has_no_hue() {
        let below = [0.9, 0.5, 0.2];
        let grey = BlendMode::Hue.blend(below, [0.1; 3]);
        assert_eq!(BlendMode::Hue.blend(below, [0.1, 0.1, 0.100_000_01]), grey);
    }

    #[test]
    fn dodge_and_burn_at_their_ends() {
        let grey = |mode: BlendMode, b: f32, s: f32| mode.blend([b; 3], [s; 3])[0];
        assert_eq!(grey(BlendMode::ColorDodge, 0.5, 1.0), 1.0);
        assert_eq!(grey(BlendMode::ColorDodge, 0.0, 1.0), 0.0);
        assert_eq!(grey(BlendMode::ColorBurn, 1.0, 0.0), 1.0);
        assert_eq!(grey(BlendMode::ColorBurn, 0.5, 0.0), 0.0);
    }

    #[test]
    fn the_ends_of_the_range_stay_in_the_range() {
        let ends = [0.0, 0.5, 1.0, f32::NAN];
        let colours: Vec<[f32; 3]> = (ends.iter())
            .flat_map(|&r| ends.iter().flat_map(move |&g| ends.map(|b| [r, g, b])))
            .collect();
        for mode in BlendMode::ALL {
            for &below in &colours {
                for &s in &colours {
                    let out = mode.blend(below, s);
                    assert!(out.iter().all(|v| (0.0..=1.0).contains(v)), "{mode:?}");
                    for alpha in [0.0, 1.0] {
                        let cue = [0.0, 0.0, 0.0, alpha];
                        let out = mode.composite(below.map(unit), cue, 0.5);
                        assert!(out.iter().all(|v| v.is_finite()), "{mode:?}");
                    }
                }
            }
        }
    }

    /// 64 over 64 at full and half opacity, in 8-bit steps.
    #[test]
    fn opacity_mixes_what_is_below_with_the_blended_colour() {
        let grey = 64.0 / 255.0;
        let cue = [grey, grey, grey, 1.0];
        for (mode, full, half) in [
            (BlendMode::Multiply, 16.0, 40.0),
            (BlendMode::Screen, 112.0, 88.0),
            (BlendMode::Overlay, 32.0, 48.0),
            (BlendMode::Difference, 0.0, 32.0),
        ] {
            for (opacity, want) in [(1.0, full), (0.5, half), (0.0, 64.0)] {
                let [got, ..] = mode.composite([grey; 3], cue, opacity);
                assert!((got * 255.0 - want).abs() < 0.6, "{mode:?} {opacity}");
            }
        }
    }

    #[test]
    fn normal_at_full_opacity_gives_an_opaque_pixel_bit_for_bit() {
        for step in 0..=255u16 {
            let v = f32::from(step) / 255.0;
            let out = BlendMode::Normal.composite([0.3, 0.7, 0.9], [v, v, v, 1.0], 1.0);
            assert_eq!(out.map(f32::to_bits), [v; 3].map(f32::to_bits));
        }
    }
}
