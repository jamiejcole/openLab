// SPDX-License-Identifier: GPL-3.0-or-later

//! The show's catalogue of picture effects and blend modes (`openlab-core`) against the maths
//! here: the same names, in the same order, with the same ranges.

use openlab_core::{EffectKind, Medium, ParamRange};

use super::{BlendMode, BlurShape, Chain, Effect, Range, Screen, Shape, TintMode, ranges as r};

/// The range of each number of `kind`, in the catalogue's order.
fn numbers(kind: EffectKind) -> Vec<(&'static str, Range)> {
    match kind {
        EffectKind::Colour => vec![
            ("brightness", r::BRIGHTNESS),
            ("contrast", r::CONTRAST),
            ("hue", r::HUE),
            ("saturation", r::SATURATION),
        ],
        EffectKind::Exposure => vec![("stops", r::EXPOSURE)],
        EffectKind::Gamma => vec![("power", r::GAMMA)],
        EffectKind::Tint => vec![
            ("red", r::TINT_CHANNEL),
            ("green", r::TINT_CHANNEL),
            ("blue", r::TINT_CHANNEL),
            ("amount", r::TINT_AMOUNT),
        ],
        EffectKind::Invert => vec![("min", r::INVERT_MIN), ("max", r::INVERT_MAX)],
        EffectKind::Temperature => vec![("kelvin", r::TEMPERATURE)],
        EffectKind::Key => vec![
            ("threshold", r::KEY_THRESHOLD),
            ("softness", r::KEY_SOFTNESS),
            ("spill", r::KEY_SPILL),
        ],
        EffectKind::Shutter => vec![
            ("left", r::SHUTTER_SIDE),
            ("right", r::SHUTTER_SIDE),
            ("top", r::SHUTTER_SIDE),
            ("bottom", r::SHUTTER_SIDE),
            ("softness", r::SHUTTER_SOFTNESS),
        ],
        EffectKind::Blur => vec![("radius", r::BLUR_RADIUS)],
        EffectKind::Sharpen => vec![("amount", r::SHARPEN_AMOUNT), ("radius", r::SHARPEN_RADIUS)],
        EffectKind::Bloom => vec![
            ("intensity", r::BLOOM_INTENSITY),
            ("radius", r::BLOOM_RADIUS),
        ],
        EffectKind::Shadow => vec![
            ("distance", r::SHADOW_DISTANCE),
            ("angle", r::SHADOW_ANGLE),
            ("blur", r::SHADOW_BLUR),
            ("opacity", r::SHADOW_OPACITY),
        ],
        EffectKind::Eq | EffectKind::Compressor | EffectKind::Delay | EffectKind::Reverb => {
            panic!("{kind:?} is no picture's")
        }
    }
}

/// An effect of `kind` as a cue stores it, at its defaults but for `fields`.
fn stored(kind: EffectKind, fields: &[(&str, f64)]) -> openlab_core::Effect {
    let id = openlab_core::EffectId(uuid::Uuid::from_u128(1));
    let mut json = serde_json::to_value(openlab_core::Effect::new(id, kind)).unwrap();
    for (key, value) in fields {
        json["params"][*key] = serde_json::json!(value);
    }
    serde_json::from_value(json).unwrap()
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
            "shutter",
            "blur",
            "sharpen",
            "bloom",
            "shadow"
        ]
    );
    for kind in kinds {
        let numbers = numbers(kind);
        let effect = Effect::of(&stored(kind, &[])).unwrap();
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
        // As added, these change nothing; the others are seen at once.
        let changes = !matches!(
            kind,
            EffectKind::Colour
                | EffectKind::Exposure
                | EffectKind::Gamma
                | EffectKind::Temperature
                | EffectKind::Shutter
        );
        assert_eq!(
            Chain::new(&[effect], BlendMode::Normal).is_plain(),
            !changes,
            "{kind:?}"
        );
    }
    assert_eq!(openlab_core::MAX_CUE_EFFECTS, super::MAX_EFFECTS);
}

/// Every blend mode and every choice of an effect the show can store is drawn as the one of its
/// name and as no other, and each the maths has can be stored. The matches back fail to build
/// when the maths gains one.
#[test]
fn every_stored_choice_is_drawn_as_itself_alone() {
    let stored_as = |mode: BlendMode| {
        use openlab_core::BlendMode as Stored;
        match mode {
            BlendMode::Normal => Stored::Normal,
            BlendMode::Darken => Stored::Darken,
            BlendMode::Multiply => Stored::Multiply,
            BlendMode::ColorBurn => Stored::ColorBurn,
            BlendMode::LinearBurn => Stored::LinearBurn,
            BlendMode::Lighten => Stored::Lighten,
            BlendMode::Screen => Stored::Screen,
            BlendMode::ColorDodge => Stored::ColorDodge,
            BlendMode::Add => Stored::Add,
            BlendMode::Overlay => Stored::Overlay,
            BlendMode::SoftLight => Stored::SoftLight,
            BlendMode::HardLight => Stored::HardLight,
            BlendMode::VividLight => Stored::VividLight,
            BlendMode::LinearLight => Stored::LinearLight,
            BlendMode::PinLight => Stored::PinLight,
            BlendMode::HardMix => Stored::HardMix,
            BlendMode::Difference => Stored::Difference,
            BlendMode::Exclusion => Stored::Exclusion,
            BlendMode::Subtract => Stored::Subtract,
            BlendMode::Divide => Stored::Divide,
            BlendMode::Hue => Stored::Hue,
            BlendMode::Saturation => Stored::Saturation,
            BlendMode::Color => Stored::Color,
            BlendMode::Luminosity => Stored::Luminosity,
        }
    };
    for mode in openlab_core::BlendMode::ALL {
        let here = BlendMode::from(mode);
        assert_eq!(stored_as(here), mode);
        assert_eq!(format!("{here:?}"), format!("{mode:?}"));
    }
    for here in BlendMode::ALL {
        assert_eq!(BlendMode::from(stored_as(here)), here);
    }
    assert_eq!(openlab_core::BlendMode::ALL.len(), BlendMode::ALL.len());

    let mut choices = Vec::new();
    for kind in EffectKind::ALL {
        for spec in kind.params() {
            if let (Medium::Picture, ParamRange::Choice { values, .. }) =
                (kind.medium(), &spec.range)
            {
                choices.push((kind, spec.key.as_ref(), values.to_vec()));
            }
        }
    }
    let two = vec![0.0, 1.0];
    let want = [
        (EffectKind::Tint, "mode", two.clone()),
        (EffectKind::Key, "screen", two.clone()),
        (EffectKind::Shutter, "shape", two.clone()),
        (EffectKind::Blur, "shape", vec![0.0, 1.0, 2.0]),
    ];
    assert_eq!(choices, want);
    for value in two {
        let back = match TintMode::of(value) {
            TintMode::Sepia => 0.0,
            TintMode::Colour => 1.0,
        };
        assert_eq!(back, value);
        let back = match Screen::of(value) {
            Screen::Green => 0.0,
            Screen::Blue => 1.0,
        };
        assert_eq!(back, value);
        let back = match Shape::of(value) {
            Shape::Rectangle => 0.0,
            Shape::Ellipse => 1.0,
        };
        assert_eq!(back, value);
    }
    for value in [0.0, 1.0, 2.0] {
        let back = match BlurShape::of(value) {
            BlurShape::Box => 0.0,
            BlurShape::Disc => 1.0,
            BlurShape::Gaussian => 2.0,
        };
        assert_eq!(back, value);
    }
}

/// Every stored number goes to the maths' number of its name, every choice to the thing it
/// names; an effect switched off, or a sound's, to none.
#[test]
fn a_cues_effects_and_mode_reach_the_maths_by_name() {
    for kind in EffectKind::ALL {
        if kind.medium() != Medium::Picture {
            assert_eq!(Effect::of(&stored(kind, &[])), None, "{kind:?}");
            continue;
        }
        // A different value for each.
        let values: Vec<(&str, f64)> = (numbers(kind).into_iter().enumerate())
            .map(|(i, (name, range))| {
                let part = (i as f64 + 1.0) / 8.0;
                (name, range.min + (range.max - range.min) * part)
            })
            .collect();
        let effect = Effect::of(&stored(kind, &values)).unwrap();
        let debug = format!("{effect:?}");
        let of = |key: &str| values.iter().find(|(k, _)| *k == key).unwrap().1;
        for (key, value) in &values {
            let said = if ["red", "green", "blue"].contains(key) {
                format!("rgb: {:?}", [of("red"), of("green"), of("blue")])
            } else {
                format!("{key}: {value:?}")
            };
            assert!(debug.contains(&said), "{said} in {debug}");
        }
        for (choice, second) in [
            ("mode", "mode: Colour"),
            ("screen", "screen: Blue"),
            (
                "shape",
                if kind == EffectKind::Blur {
                    "shape: Disc"
                } else {
                    "shape: Ellipse"
                },
            ),
        ] {
            if kind.params().iter().any(|s| s.key == choice) {
                let other = Effect::of(&stored(kind, &[(choice, 1.0)])).unwrap();
                assert!(format!("{other:?}").contains(second), "{other:?}");
                assert!(!debug.contains(second), "{debug}");
            }
        }
        let mut off = stored(kind, &values);
        off.on = false;
        assert_eq!(Effect::of(&off), None);
    }
    for mode in openlab_core::BlendMode::ALL {
        let look = openlab_core::PictureLook {
            blend_mode: mode,
            picture_effects: vec![stored(EffectKind::Invert, &[])].into(),
        };
        let want = Chain::new(&[Effect::Invert { min: 1.0, max: 0.0 }], mode.into());
        assert_eq!(Chain::from(&look), want);
    }
    let look = openlab_core::PictureLook {
        blend_mode: openlab_core::BlendMode::Invalid,
        ..Default::default()
    };
    assert!(Chain::from(&look).is_plain());
}
