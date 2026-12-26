// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects' parameters: names, ranges, defaults, and their values as they glide.

use super::smoothing::{Glide, Path};
use super::{delay, dynamics, eq, reverb};

/// The most parameters an effect has (the equaliser's).
pub(super) const MAX_PARAMS: usize = eq::PARAMS.len();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    Eq,
    Compressor,
    Delay,
    Reverb,
}

impl EffectKind {
    pub const ALL: [EffectKind; 4] = [
        EffectKind::Eq,
        EffectKind::Compressor,
        EffectKind::Delay,
        EffectKind::Reverb,
    ];

    /// Its parameters. A parameter's place in this list is the number [`Chain::set`] takes.
    ///
    /// [`Chain::set`]: super::Chain::set
    pub fn params(self) -> &'static [ParamSpec] {
        match self {
            EffectKind::Eq => &eq::PARAMS,
            EffectKind::Compressor => &dynamics::PARAMS,
            EffectKind::Delay => &delay::PARAMS,
            EffectKind::Reverb => &reverb::PARAMS,
        }
    }

    /// The number of the parameter called `name`.
    pub fn param(self, name: &str) -> Option<usize> {
        self.params().iter().position(|p| p.name == name)
    }
}

/// One parameter. Switches are 0 (off) or 1 (on).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParamSpec {
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Only the two ends exist: a switch (0 or 1) or a slope (12 or 24 dB per octave).
    ends: bool,
    path: Path,
}

impl ParamSpec {
    pub(super) const fn even(name: &'static str, min: f32, max: f32, default: f32) -> Self {
        ParamSpec {
            name,
            min,
            max,
            default,
            ends: false,
            path: Path::Even,
        }
    }

    /// Times and frequencies.
    pub(super) const fn ratio(name: &'static str, min: f32, max: f32, default: f32) -> Self {
        let path = Path::Ratio;
        ParamSpec {
            path,
            ..Self::even(name, min, max, default)
        }
    }

    /// The frequency of a high-pass or a low-pass.
    pub(super) const fn cut(name: &'static str, min: f32, max: f32, default: f32) -> Self {
        let path = Path::Period;
        ParamSpec {
            path,
            ..Self::even(name, min, max, default)
        }
    }

    /// One of the two values `min` (the default) and `max`.
    pub(super) const fn ends(name: &'static str, min: f32, max: f32) -> Self {
        ParamSpec {
            ends: true,
            ..Self::even(name, min, max, min)
        }
    }

    pub(super) const fn switch(name: &'static str) -> Self {
        Self::ends(name, 0.0, 1.0)
    }

    /// `value` as this parameter takes it: inside its range, the nearer end for a switch or a slope,
    /// the default for NaN.
    pub fn clean(&self, value: f32) -> f32 {
        if value.is_nan() {
            return self.default;
        }
        let v = value.clamp(self.min, self.max);
        match self.ends {
            true if v < (self.min + self.max) * 0.5 => self.min,
            true => self.max,
            false => v,
        }
    }
}

/// An effect as a chain is built with it. New ones are on, with every parameter at its default.
#[derive(Clone, Copy, Debug)]
pub struct EffectSpec {
    pub kind: EffectKind,
    pub on: bool,
    values: [f32; MAX_PARAMS],
}

impl EffectSpec {
    pub fn new(kind: EffectKind) -> Self {
        let mut values = [0.0; MAX_PARAMS];
        for (v, p) in values.iter_mut().zip(kind.params()) {
            *v = p.default;
        }
        EffectSpec {
            kind,
            on: true,
            values,
        }
    }

    /// Sets parameter number `param`, held to its range; false when there is none.
    pub fn set(&mut self, param: usize, value: f32) -> bool {
        match (self.kind.params().get(param), self.values.get_mut(param)) {
            (Some(p), Some(v)) => {
                *v = p.clean(value);
                true
            }
            _ => false,
        }
    }
}

/// An effect's parameters as it runs.
#[derive(Clone, Debug)]
pub(super) struct Params {
    specs: &'static [ParamSpec],
    glides: [Glide; MAX_PARAMS],
    /// Whether any is on its way.
    moving: bool,
}

impl Params {
    pub(super) fn new(spec: &EffectSpec) -> Self {
        let specs = spec.kind.params();
        let mut glides = [Glide::default(); MAX_PARAMS];
        for ((g, p), v) in glides.iter_mut().zip(specs).zip(spec.values) {
            *g = Glide::new(p.clean(v), p.path);
        }
        Params {
            specs,
            glides,
            moving: false,
        }
    }

    pub(super) fn aim(&mut self, param: usize, value: f32, ticks: u32) -> bool {
        match (self.specs.get(param), self.glides.get_mut(param)) {
            (Some(p), Some(g)) => {
                g.aim(p.clean(value), ticks);
                self.moving = true;
                true
            }
            _ => false,
        }
    }

    pub(super) fn snap(&mut self) {
        if std::mem::take(&mut self.moving) {
            let glides = self.glides.iter_mut().take(self.specs.len());
            glides.for_each(Glide::snap);
        }
    }

    /// One tick; whether any value moved.
    pub(super) fn tick(&mut self) -> bool {
        if self.moving {
            let glides = self.glides.iter_mut().take(self.specs.len());
            self.moving = glides.fold(false, |any, g| g.tick() | any);
        }
        self.moving
    }

    pub(super) fn value(&self, param: usize) -> f64 {
        self.glides.get(param).map_or(0.0, Glide::value)
    }

    /// Where the value is going.
    pub(super) fn target(&self, param: usize) -> f64 {
        self.glides.get(param).map_or(0.0, Glide::target)
    }
}
