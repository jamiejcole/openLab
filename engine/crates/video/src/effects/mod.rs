// SPDX-License-Identifier: GPL-3.0-or-later

//! Video effects and blend modes (VID-10): their parameters and ranges ([`Effect`]), the
//! packing of a cue's chain for the shader ([`Chain`]), the reference maths ([`Chain::apply`],
//! [`BlendMode::composite`]) and the shader texts.
//!
//! Arithmetic is on the stored (gamma-encoded) values. The shader source is
//! `shaders/effects.wgsl`; the Metal and Direct3D texts beside it are made from it by `naga`
//! and checked in (`shader_tests.rs`). Each text has the entry points `effects_vertex` and
//! `effects_fragment`, with the quad at buffer 0, the chain at buffer 1, the picture at
//! texture 0 and what is below at texture 1.
//!
//! Effects that read a pixel's surroundings are drawn before that in passes of their own
//! (`area.rs`, `shaders/area.wgsl`: `area_vertex` and `area_fragment`, the pass at buffer 0, its
//! two textures at 0 and 1).

mod area;
#[cfg(test)]
mod area_tests;
mod blend;
#[cfg(test)]
mod catalogue_tests;
mod chain;
mod look;
#[cfg(test)]
mod shader_tests;

#[cfg(test)]
pub use area::reference;
pub use area::{AreaBytes, BlurShape, Layout, Part, Pass, Sides, Slot, Work};
pub use blend::BlendMode;
pub use chain::{
    Chain, ChainBytes, Effect, MAX_EFFECTS, NEUTRAL_KELVIN, OpBytes, Range, Screen, Shape,
    TintMode, ranges,
};

/// The Metal text of the shader.
pub const METAL: &str = include_str!("../../shaders/generated/effects.metal");
/// The Direct3D (shader model 5.0) text of the shader.
pub const HLSL: &str = include_str!("../../shaders/generated/effects.hlsl");
/// The same of the passes' shader.
pub const AREA_METAL: &str = include_str!("../../shaders/generated/area.metal");
pub const AREA_HLSL: &str = include_str!("../../shaders/generated/area.hlsl");
