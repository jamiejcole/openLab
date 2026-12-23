// SPDX-License-Identifier: GPL-3.0-or-later

//! The show's catalogue of picture effects and blend modes (`openlab-core`) against the maths
//! here: the same names, in the same order, with the same ranges.

use openlab_core::{EffectKind, Medium, ParamRange, ParamValue};

use super::{BlendMode, Chain, Effect, Range, Screen, Shape, TintMode, ranges as r};

/// The maths' effect of `kind` with the catalogue's defaults, and the range of each of its
/// numbers in the catalogue's order.
fn here(kind: EffectKind) -> (Effect, Vec<(&'static str, Range)>) {
    let default = |key: &str| {
        let spec = kind.params().iter().find(|s| s.key == key).unwrap();
        match spec.default_value() {
            ParamValue::Number(v) => v,
            ParamValue::Switch(_) => panic!("{key} is a switch"),
        }
    };
    let side = |name| (name, r::SHUTTER_SIDE);
    match kind {
        EffectKind::Colour => (
            Effect::Colour {
                brightness: default("brightness"),
                contrast: default("contrast"),
                hue: default("hue"),
                saturation: default("saturation"),
            },
            vec![
                ("brightness", r::BRIGHTNESS),
                ("contrast", r::CONTRAST),
                ("hue", r::HUE),
                ("saturation", r::SATURATION),
            ],
        ),
        EffectKind::Exposure => (
            Effect::Exposure {
                stops: default("stops"),
            },
            vec![("stops", r::EXPOSURE)],
        ),
        EffectKind::Gamma => (
            Effect::Gamma {
                power: default("power"),
            },
            vec![("power", r::GAMMA)],
        ),
        EffectKind::Tint => (
            Effect::Tint {
                mode: [TintMode::Sepia, TintMode::Colour][default("mode") as usize],
                rgb: [default("red"), default("green"), default("blue")],
                amount: default("amount"),
            },
            vec![
                ("red", r::TINT_CHANNEL),
                ("green", r::TINT_CHANNEL),
                ("blue", r::TINT_CHANNEL),
                ("amount", r::TINT_AMOUNT),
            ],
        ),
        EffectKind::Invert => (
            Effect::Invert {
                min: default("min"),
                max: default("max"),
            },
            vec![("min", r::INVERT_MIN), ("max", r::INVERT_MAX)],
        ),
        EffectKind::Temperature => (
            Effect::Temperature {
                kelvin: default("kelvin"),
            },
            vec![("kelvin", r::TEMPERATURE)],
        ),
        EffectKind::Key => (
            Effect::Key {
                screen: [Screen::Green, Screen::Blue][default("screen") as usize],
                threshold: default("threshold"),
                softness: default("softness"),
                spill: default("spill"),
            },
            vec![
                ("threshold", r::KEY_THRESHOLD),
                ("softness", r::KEY_SOFTNESS),
                ("spill", r::KEY_SPILL),
            ],
        ),
        EffectKind::Shutter => (
            Effect::Shutter {
                shape: [Shape::Rectangle, Shape::Ellipse][default("shape") as usize],
                left: default("left"),
                right: default("right"),
                top: default("top"),
                bottom: default("bottom"),
                softness: default("softness"),
            },
            vec![
                side("left"),
                side("right"),
                side("top"),
                side("bottom"),
                ("softness", r::SHUTTER_SOFTNESS),
            ],
        ),
        EffectKind::Eq | EffectKind::Compressor | EffectKind::Delay | EffectKind::Reverb => {
            panic!("{kind:?} is no picture's")
        }
    }
}

#[test]
fn the_catalogue_and_the_maths_agree_in_names_order_and_ranges() {
    let kinds: Vec<EffectKind> = (EffectKind::ALL.into_iter())
        .filter(|k| k.medium() == Medium::Picture)
        .collect();
    assert_eq!(
        kinds.iter().map(|k| k.name()).collect::<Vec<_>>(),
        [
            "colour",
            "exposure",
            "gamma",
            "tint",
            "invert",
            "temperature",
            "key",
            "shutter"
        ]
    );
    for kind in kinds {
        let (effect, numbers) = here(kind);
        let debug = format!("{effect:?}");
        assert!(debug.to_lowercase().starts_with(kind.name()), "{debug}");
        let catalogue: Vec<(&str, f64, f64)> = (kind.params().iter())
            .filter_map(|s| match s.range {
                ParamRange::Number { min, max, .. } => Some((s.key.as_ref(), min, max)),
                _ => None,
            })
            .collect();
        let maths: Vec<(&str, f64, f64)> =
            numbers.iter().map(|(n, r)| (*n, r.min, r.max)).collect();
        assert_eq!(catalogue, maths, "{kind:?}");
        // As many choices as the maths has; the matches fail to build when it gains one.
        for spec in kind.params() {
            let ParamRange::Choice { values, .. } = &spec.range else {
                continue;
            };
            let count = match (kind, spec.key.as_ref()) {
                (EffectKind::Tint, "mode") => [TintMode::Sepia, TintMode::Colour]
                    .map(|c| match c {
                        TintMode::Sepia | TintMode::Colour => c,
                    })
                    .len(),
                (EffectKind::Key, "screen") => [Screen::Green, Screen::Blue]
                    .map(|c| match c {
                        Screen::Green | Screen::Blue => c,
                    })
                    .len(),
                (EffectKind::Shutter, "shape") => [Shape::Rectangle, Shape::Ellipse]
                    .map(|c| match c {
                        Shape::Rectangle | Shape::Ellipse => c,
                    })
                    .len(),
                other => panic!("a choice the maths does not have: {other:?}"),
            };
            let numbers: Vec<f64> = (0..count).map(|n| n as f64).collect();
            assert_eq!(values.as_ref(), numbers, "{kind:?} {}", spec.key);
        }
        // As added, these change nothing; tint, invert and key are seen at once.
        let changes = matches!(
            kind,
            EffectKind::Tint | EffectKind::Invert | EffectKind::Key
        );
        assert_eq!(
            Chain::new(&[effect], BlendMode::Normal).is_plain(),
            !changes,
            "{kind:?}"
        );
    }
    assert_eq!(openlab_core::MAX_CUE_EFFECTS, super::MAX_EFFECTS);
    let modes = openlab_core::BlendMode::ALL.map(|m| format!("{m:?}"));
    assert_eq!(modes, BlendMode::ALL.map(|m| format!("{m:?}")));
}
