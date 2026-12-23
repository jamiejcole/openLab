// SPDX-License-Identifier: GPL-3.0-or-later

//! A cue's stored blend mode and effects (`openlab-core`) as the maths has them.

use openlab_core::{EffectKind, ParamValue, PictureLook};

use super::{BlendMode, Chain, Effect, Screen, Shape, TintMode};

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
        // A choice of two is stored as 0 or 1.
        let second = |key: &str| n(key) >= 0.5;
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
                mode: if second("mode") {
                    TintMode::Colour
                } else {
                    TintMode::Sepia
                },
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
                screen: if second("screen") {
                    Screen::Blue
                } else {
                    Screen::Green
                },
                threshold: n("threshold"),
                softness: n("softness"),
                spill: n("spill"),
            },
            EffectKind::Shutter => Self::Shutter {
                shape: if second("shape") {
                    Shape::Ellipse
                } else {
                    Shape::Rectangle
                },
                left: n("left"),
                right: n("right"),
                top: n("top"),
                bottom: n("bottom"),
                softness: n("softness"),
            },
            EffectKind::Eq | EffectKind::Compressor | EffectKind::Delay | EffectKind::Reverb => {
                return None;
            }
        })
    }
}

impl From<&PictureLook> for Chain {
    fn from(look: &PictureLook) -> Self {
        // Both lists of modes are in menu order; what is none of them is Normal.
        let mode = (BlendMode::ALL.get(look.blend_mode as usize)).copied();
        let effects: Vec<Effect> = (look.picture_effects.iter())
            .filter_map(Effect::of)
            .collect();
        Self::new(&effects, mode.unwrap_or_default())
    }
}
