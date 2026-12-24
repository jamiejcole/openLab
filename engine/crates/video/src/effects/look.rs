// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue's stored blend mode and effects (`openlab-core`) as the maths has them.

use openlab_core::{EffectKind, ParamValue, PictureLook};

use super::{BlendMode, BlurShape, Chain, Effect, Screen, Shape, TintMode};

impl From<openlab_core::BlendMode> for BlendMode {
    fn from(mode: openlab_core::BlendMode) -> Self {
        use openlab_core::BlendMode as Stored;
        match mode {
            // What is none of the modes is Normal.
            Stored::Normal | Stored::Invalid => Self::Normal,
            Stored::Darken => Self::Darken,
            Stored::Multiply => Self::Multiply,
            Stored::ColorBurn => Self::ColorBurn,
            Stored::LinearBurn => Self::LinearBurn,
            Stored::Lighten => Self::Lighten,
            Stored::Screen => Self::Screen,
            Stored::ColorDodge => Self::ColorDodge,
            Stored::Add => Self::Add,
            Stored::Overlay => Self::Overlay,
            Stored::SoftLight => Self::SoftLight,
            Stored::HardLight => Self::HardLight,
            Stored::VividLight => Self::VividLight,
            Stored::LinearLight => Self::LinearLight,
            Stored::PinLight => Self::PinLight,
            Stored::HardMix => Self::HardMix,
            Stored::Difference => Self::Difference,
            Stored::Exclusion => Self::Exclusion,
            Stored::Subtract => Self::Subtract,
            Stored::Divide => Self::Divide,
            Stored::Hue => Self::Hue,
            Stored::Saturation => Self::Saturation,
            Stored::Color => Self::Color,
            Stored::Luminosity => Self::Luminosity,
        }
    }
}

/// A choice of two is stored as 0 or 1; anything else is the nearer of them.
fn choice<T>(stored: f64, zero: T, one: T) -> T {
    if stored >= 0.5 { one } else { zero }
}

impl TintMode {
    pub(super) fn of(stored: f64) -> Self {
        choice(stored, Self::Sepia, Self::Colour)
    }
}

impl Screen {
    pub(super) fn of(stored: f64) -> Self {
        choice(stored, Self::Green, Self::Blue)
    }
}

impl Shape {
    pub(super) fn of(stored: f64) -> Self {
        choice(stored, Self::Rectangle, Self::Ellipse)
    }
}

impl BlurShape {
    pub(super) fn of(stored: f64) -> Self {
        if stored >= 1.5 {
            Self::Gaussian
        } else {
            choice(stored, Self::Box, Self::Disc)
        }
    }
}

impl Effect {
    /// `effect` with its stored values ([`Chain::new`] fits them); `None` when it is switched
    /// off or no picture's.
    pub(super) fn of(effect: &openlab_core::Effect) -> Option<Self> {
        if !effect.on {
            return None;
        }
        // What is no number is fitted to the neutral value.
        let n = |key: &str| match effect.param(key) {
            Some(ParamValue::Number(v)) => v,
            _ => f64::NAN,
        };
        Some(match effect.kind()? {
            EffectKind::Colour => Self::Colour {
                brightness: n("brightness"),
                contrast: n("contrast"),
                hue: n("hue"),
                saturation: n("saturation"),
            },
            EffectKind::Exposure => Self::Exposure { stops: n("stops") },
            EffectKind::Gamma => Self::Gamma { power: n("power") },
            EffectKind::Tint => Self::Tint {
                mode: TintMode::of(n("mode")),
                rgb: [n("red"), n("green"), n("blue")],
                amount: n("amount"),
            },
            EffectKind::Invert => Self::Invert {
                min: n("min"),
                max: n("max"),
            },
            EffectKind::Temperature => Self::Temperature {
                kelvin: n("kelvin"),
            },
            EffectKind::Key => Self::Key {
                screen: Screen::of(n("screen")),
                threshold: n("threshold"),
                softness: n("softness"),
                spill: n("spill"),
            },
            EffectKind::Shutter => Self::Shutter {
                shape: Shape::of(n("shape")),
                left: n("left"),
                right: n("right"),
                top: n("top"),
                bottom: n("bottom"),
                softness: n("softness"),
            },
            EffectKind::Blur => Self::Blur {
                shape: BlurShape::of(n("shape")),
                radius: n("radius"),
            },
            EffectKind::Sharpen => Self::Sharpen {
                amount: n("amount"),
                radius: n("radius"),
            },
            EffectKind::Bloom => Self::Bloom {
                intensity: n("intensity"),
                radius: n("radius"),
            },
            EffectKind::Shadow => Self::Shadow {
                distance: n("distance"),
                angle: n("angle"),
                blur: n("blur"),
                opacity: n("opacity"),
            },
            EffectKind::Eq | EffectKind::Compressor | EffectKind::Delay | EffectKind::Reverb => {
                return None;
            }
        })
    }
}

impl From<&PictureLook> for Chain {
    fn from(look: &PictureLook) -> Self {
        let effects: Vec<Effect> = (look.picture_effects.iter())
            .filter_map(Effect::of)
            .collect();
        Self::new(&effects, look.blend_mode.into())
    }
}
