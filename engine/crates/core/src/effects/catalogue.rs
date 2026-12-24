// SPDX-License-Identifier: GPL-3.0-or-later

//! The catalogue of openLab's own effects, of sound (AUD-16) and of pictures (VID-10): each kind, its parameters, their ranges,
//! units and defaults. The only copy: reading, defaults, checks and edits all go by it, and
//! clients get it in `welcome`, so no app keeps ranges of its own. Keys only, never words to
//! show: each app names them itself.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use super::{MAX_CUE_EFFECTS, MAX_OUTPUT_EFFECTS};

/// An effect openLab has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Eq,
    Compressor,
    Delay,
    Reverb,
    // Pictures (VID-10), in menu order.
    Colour,
    Exposure,
    Gamma,
    Tint,
    Invert,
    Temperature,
    Key,
    Shutter,
    Blur,
    Sharpen,
    Bloom,
    Shadow,
}

/// What an effect works on, and so which of a cue's lists of effects it belongs in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Medium {
    #[default]
    Sound,
    Picture,
}

impl Medium {
    pub(crate) const ALL: [Self; 2] = [Self::Sound, Self::Picture];

    pub(crate) fn is_sound(&self) -> bool {
        *self == Self::Sound
    }
}

/// What a number is counted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Hz,
    Db,
    DbPerOctave,
    Ms,
    S,
    Percent,
    /// To one, as a compressor's 3:1.
    Ratio,
    /// A bare number (a filter's Q).
    None,
    Degrees,
    /// Photographic stops (EV): each doubles the light.
    Stops,
    Kelvin,
}

/// A parameter's value: a switch or a number.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParamValue {
    Switch(bool),
    Number(f64),
}

/// The values a parameter takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ParamRange {
    Switch {
        default: bool,
    },
    /// Any number from `min` to `max`.
    Number {
        min: f64,
        max: f64,
        default: f64,
        unit: Unit,
    },
    /// One of `values`, ascending.
    Choice {
        values: Cow<'static, [f64]>,
        default: f64,
        unit: Unit,
    },
}

/// One parameter of an effect. A dot in `key` is a level of nesting in the stored `params`:
/// `band_1.freq` is `params.band_1.freq`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub key: Cow<'static, str>,
    /// Numbers that share one are one control: `colour` is red, green and blue, in that order,
    /// which an app draws as a swatch. Absent: a control of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Cow<'static, str>>,
    #[serde(flatten)]
    pub range: ParamRange,
}

/// One kind of effect with its parameters, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectSpec {
    pub kind: EffectKind,
    pub medium: Medium,
    pub params: Cow<'static, [ParamSpec]>,
}

/// Every effect openLab has, and how many a cue and an output of a patch may hold.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectCatalogue {
    pub max_per_cue: usize,
    pub max_per_output: usize,
    pub kinds: Vec<EffectSpec>,
}

impl EffectCatalogue {
    /// This engine's.
    pub fn new() -> Self {
        Self {
            max_per_cue: MAX_CUE_EFFECTS,
            max_per_output: MAX_OUTPUT_EFFECTS,
            kinds: EffectKind::ALL
                .into_iter()
                .map(|kind| EffectSpec {
                    kind,
                    medium: kind.medium(),
                    params: Cow::Borrowed(kind.params()),
                })
                .collect(),
        }
    }
}

impl Default for EffectCatalogue {
    fn default() -> Self {
        Self::new()
    }
}

impl EffectKind {
    /// Every kind, in menu order.
    pub const ALL: [Self; 16] = [
        Self::Eq,
        Self::Compressor,
        Self::Delay,
        Self::Reverb,
        Self::Colour,
        Self::Exposure,
        Self::Gamma,
        Self::Tint,
        Self::Invert,
        Self::Temperature,
        Self::Key,
        Self::Shutter,
        Self::Blur,
        Self::Sharpen,
        Self::Bloom,
        Self::Shadow,
    ];

    /// Its `kind` in a file and on the wire.
    pub fn name(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Compressor => "compressor",
            Self::Delay => "delay",
            Self::Reverb => "reverb",
            Self::Colour => "colour",
            Self::Exposure => "exposure",
            Self::Gamma => "gamma",
            Self::Tint => "tint",
            Self::Invert => "invert",
            Self::Temperature => "temperature",
            Self::Key => "key",
            Self::Shutter => "shutter",
            Self::Blur => "blur",
            Self::Sharpen => "sharpen",
            Self::Bloom => "bloom",
            Self::Shadow => "shadow",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name() == name)
    }

    pub fn medium(self) -> Medium {
        match self {
            Self::Eq | Self::Compressor | Self::Delay | Self::Reverb => Medium::Sound,
            Self::Colour
            | Self::Exposure
            | Self::Gamma
            | Self::Tint
            | Self::Invert
            | Self::Temperature
            | Self::Key
            | Self::Shutter
            | Self::Blur
            | Self::Sharpen
            | Self::Bloom
            | Self::Shadow => Medium::Picture,
        }
    }

    /// Whether it reads a pixel's surroundings: by far the costliest for the graphics card.
    pub fn reads_around(self) -> bool {
        matches!(
            self,
            Self::Blur | Self::Sharpen | Self::Bloom | Self::Shadow
        )
    }

    /// Its parameters, in the order they are stored and shown.
    pub fn params(self) -> &'static [ParamSpec] {
        match self {
            Self::Eq => EQ,
            Self::Compressor => COMPRESSOR,
            Self::Delay => DELAY,
            Self::Reverb => REVERB,
            Self::Colour => COLOUR,
            Self::Exposure => EXPOSURE,
            Self::Gamma => GAMMA,
            Self::Tint => TINT,
            Self::Invert => INVERT,
            Self::Temperature => TEMPERATURE,
            Self::Key => KEY,
            Self::Shutter => SHUTTER,
            Self::Blur => BLUR,
            Self::Sharpen => SHARPEN,
            Self::Bloom => BLOOM,
            Self::Shadow => SHADOW,
        }
    }
}

impl ParamSpec {
    pub fn default_value(&self) -> ParamValue {
        match &self.range {
            ParamRange::Switch { default } => ParamValue::Switch(*default),
            ParamRange::Number { default, .. } | ParamRange::Choice { default, .. } => {
                ParamValue::Number(*default)
            }
        }
    }

    /// The value it may hold nearest to `value`: itself when it may hold it, the default when
    /// it is of the other type or not a number.
    pub fn nearest(&self, value: ParamValue) -> ParamValue {
        match (&self.range, value) {
            (ParamRange::Switch { .. }, ParamValue::Switch(_)) => value,
            (ParamRange::Number { min, max, .. }, ParamValue::Number(v)) if !v.is_nan() => {
                ParamValue::Number(v.clamp(*min, *max))
            }
            (ParamRange::Choice { values, .. }, ParamValue::Number(v)) if !v.is_nan() => values
                .iter()
                .copied()
                .min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()))
                .map_or(self.default_value(), ParamValue::Number),
            _ => self.default_value(),
        }
    }
}

impl ParamSpec {
    /// As [`Self::nearest`], for what a Fade cue holds for a number of a picture: what it goes to
    /// (its range) or, in a relative Fade, what is added to it (from minus to plus the width of
    /// its range). Both whatever the Fade's mode is now, so a change of the mode loses nothing;
    /// the Fade holds what comes of it within the range when it runs.
    pub(crate) fn nearest_faded(&self, value: ParamValue) -> ParamValue {
        match (&self.range, value) {
            (ParamRange::Number { min, max, .. }, ParamValue::Number(v)) if !v.is_nan() => {
                let width = max - min;
                ParamValue::Number(v.clamp(min.min(-width), max.max(width)))
            }
            _ => self.nearest(value),
        }
    }
}

const fn switch(key: &'static str, default: bool) -> ParamSpec {
    ParamSpec {
        key: Cow::Borrowed(key),
        group: None,
        range: ParamRange::Switch { default },
    }
}

const fn number(key: &'static str, min: f64, max: f64, default: f64, unit: Unit) -> ParamSpec {
    ParamSpec {
        key: Cow::Borrowed(key),
        group: None,
        range: ParamRange::Number {
            min,
            max,
            default,
            unit,
        },
    }
}

const fn freq(key: &'static str, default: f64) -> ParamSpec {
    number(key, 20.0, 20_000.0, default, Unit::Hz)
}

const fn gain(key: &'static str) -> ParamSpec {
    number(key, -24.0, 24.0, 0.0, Unit::Db)
}

const fn q(key: &'static str) -> ParamSpec {
    number(key, 0.1, 18.0, 1.0, Unit::None)
}

const fn percent(key: &'static str, max: f64, default: f64) -> ParamSpec {
    number(key, 0.0, max, default, Unit::Percent)
}

const fn slope(key: &'static str) -> ParamSpec {
    ParamSpec {
        key: Cow::Borrowed(key),
        group: None,
        range: ParamRange::Choice {
            values: Cow::Borrowed(&[12.0, 24.0]),
            default: 12.0,
            unit: Unit::DbPerOctave,
        },
    }
}

static EQ: &[ParamSpec] = &[
    switch("high_pass.on", false),
    freq("high_pass.freq", 80.0),
    slope("high_pass.slope"),
    switch("low_shelf.on", false),
    freq("low_shelf.freq", 100.0),
    gain("low_shelf.gain"),
    switch("band_1.on", false),
    freq("band_1.freq", 200.0),
    gain("band_1.gain"),
    q("band_1.q"),
    switch("band_2.on", false),
    freq("band_2.freq", 800.0),
    gain("band_2.gain"),
    q("band_2.q"),
    switch("band_3.on", false),
    freq("band_3.freq", 2500.0),
    gain("band_3.gain"),
    q("band_3.q"),
    switch("band_4.on", false),
    freq("band_4.freq", 6000.0),
    gain("band_4.gain"),
    q("band_4.q"),
    switch("high_shelf.on", false),
    freq("high_shelf.freq", 8000.0),
    gain("high_shelf.gain"),
    switch("low_pass.on", false),
    freq("low_pass.freq", 12_000.0),
    slope("low_pass.slope"),
    gain("output"),
];

static COMPRESSOR: &[ParamSpec] = &[
    number("threshold", -60.0, 0.0, -18.0, Unit::Db),
    number("ratio", 1.0, 20.0, 3.0, Unit::Ratio),
    number("attack", 0.1, 200.0, 10.0, Unit::Ms),
    number("release", 5.0, 2000.0, 120.0, Unit::Ms),
    number("knee", 0.0, 24.0, 6.0, Unit::Db),
    number("makeup", 0.0, 24.0, 0.0, Unit::Db),
    switch("limiter_on", false),
    number("ceiling", -24.0, 0.0, -1.0, Unit::Db),
];

static DELAY: &[ParamSpec] = &[
    number("time", 1.0, 2000.0, 350.0, Unit::Ms),
    percent("feedback", 95.0, 30.0),
    number("high_cut", 1000.0, 20_000.0, 8000.0, Unit::Hz),
    switch("ping_pong", false),
    percent("mix", 100.0, 25.0),
];

static REVERB: &[ParamSpec] = &[
    percent("size", 100.0, 50.0),
    number("decay", 0.2, 20.0, 2.0, Unit::S),
    number("pre_delay", 0.0, 200.0, 20.0, Unit::Ms),
    percent("damping", 100.0, 50.0),
    number("low_cut", 20.0, 1000.0, 100.0, Unit::Hz),
    percent("width", 100.0, 100.0),
    percent("mix", 100.0, 20.0),
];

/// A number of a picture effect without a unit.
const fn plain(key: &'static str, min: f64, max: f64, default: f64) -> ParamSpec {
    number(key, min, max, default, Unit::None)
}

/// One of two named things, stored as 0 or 1.
const fn either(key: &'static str) -> ParamSpec {
    ParamSpec {
        key: Cow::Borrowed(key),
        group: None,
        range: ParamRange::Choice {
            values: Cow::Borrowed(&[0.0, 1.0]),
            default: 0.0,
            unit: Unit::None,
        },
    }
}

/// A channel of an effect's colour, white by default.
const fn channel(key: &'static str) -> ParamSpec {
    ParamSpec {
        key: Cow::Borrowed(key),
        group: Some(Cow::Borrowed("colour")),
        range: ParamRange::Number {
            min: 0.0,
            max: 1.0,
            default: 1.0,
            unit: Unit::None,
        },
    }
}

// The ranges of pictures are those the stage host's maths fits to (`openlab-video`,
// `effects::ranges`); a test there holds the two together.
static COLOUR: &[ParamSpec] = &[
    plain("brightness", -1.0, 1.0, 0.0),
    plain("contrast", 0.0, 4.0, 1.0),
    number("hue", -180.0, 180.0, 0.0, Unit::Degrees),
    plain("saturation", 0.0, 4.0, 1.0),
];

static EXPOSURE: &[ParamSpec] = &[number("stops", -8.0, 8.0, 0.0, Unit::Stops)];

static GAMMA: &[ParamSpec] = &[plain("power", 0.1, 10.0, 1.0)];

/// `mode` 0 is sepia, 1 the colour.
static TINT: &[ParamSpec] = &[
    either("mode"),
    channel("red"),
    channel("green"),
    channel("blue"),
    plain("amount", 0.0, 1.0, 1.0),
];

/// What black becomes and what white does: inverted as added.
static INVERT: &[ParamSpec] = &[plain("min", 0.0, 1.0, 1.0), plain("max", 0.0, 1.0, 0.0)];

static TEMPERATURE: &[ParamSpec] = &[number("kelvin", 4000.0, 25_000.0, 6504.0, Unit::Kelvin)];

/// `screen` 0 is green, 1 blue. It keys as added.
static KEY: &[ParamSpec] = &[
    either("screen"),
    plain("threshold", 0.0, 1.0, 0.2),
    plain("softness", 0.0, 1.0, 0.1),
    plain("spill", 0.0, 1.0, 0.5),
];

/// `shape` 0 is a rectangle, 1 an ellipse; the sides and the softness are fractions of the
/// picture.
static SHUTTER: &[ParamSpec] = &[
    either("shape"),
    plain("left", 0.0, 1.0, 0.0),
    plain("right", 0.0, 1.0, 0.0),
    plain("top", 0.0, 1.0, 0.0),
    plain("bottom", 0.0, 1.0, 0.0),
    plain("softness", 0.0, 1.0, 0.0),
];

/// `shape` 0 is a box, 1 a disc, 2 a Gaussian. Lengths, here and below, are the picture's own
/// pixels, before it is scaled.
static BLUR: &[ParamSpec] = &[
    ParamSpec {
        key: Cow::Borrowed("shape"),
        group: None,
        range: ParamRange::Choice {
            values: Cow::Borrowed(&[0.0, 1.0, 2.0]),
            default: 2.0,
            unit: Unit::None,
        },
    },
    plain("radius", 0.0, 400.0, 10.0),
];

static SHARPEN: &[ParamSpec] = &[
    plain("amount", 0.0, 2.0, 0.4),
    plain("radius", 0.0, 100.0, 2.5),
];

static BLOOM: &[ParamSpec] = &[
    plain("intensity", 0.0, 1.0, 0.5),
    plain("radius", 0.0, 100.0, 10.0),
];

/// `angle` is where the shadow falls: 0 to the right, 90 up.
static SHADOW: &[ParamSpec] = &[
    plain("distance", 0.0, 400.0, 10.0),
    number("angle", -360.0, 360.0, -45.0, Unit::Degrees),
    plain("blur", 0.0, 400.0, 10.0),
    plain("opacity", 0.0, 1.0, 0.5),
];
