// SPDX-License-Identifier: GPL-3.0-or-later

//! How a Video or Text cue's picture is drawn over what is below it, apart from where it sits
//! (`video_geometry`): its blend mode and its effects (VID-10).

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::effects::{EffectKind, Effects};
use crate::model::EffectId;

/// The blend mode and effects of a picture, stored as fields of the cue's kind; a field missing
/// from a file is its default (normal, no effects).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PictureLook {
    /// How it blends with the cues below it on its stage.
    #[serde(skip_serializing_if = "BlendMode::is_normal")]
    pub blend_mode: BlendMode,
    /// The effects its picture goes through, in order, before crop and geometry; at most
    /// [`MAX_CUE_EFFECTS`](crate::MAX_CUE_EFFECTS).
    #[serde(skip_serializing_if = "<[crate::Effect]>::is_empty")]
    pub picture_effects: Effects,
}

impl PictureLook {
    /// Normal and no effects: the picture as it is.
    pub fn is_plain(&self) -> bool {
        self.blend_mode.is_normal() && self.picture_effects.is_empty()
    }

    /// Whether the picture is seen otherwise than plain: a mode other than normal, or an effect
    /// openLab has that is switched on (whatever its values are).
    pub fn is_seen(&self) -> bool {
        !self.blend_mode.is_normal()
            || (self.picture_effects.iter()).any(|e| e.on && e.kind().is_some())
    }

    /// Whether it has an effect switched on that reads a pixel's surroundings.
    pub fn reads_around(&self) -> bool {
        let reads = |k: EffectKind| k.reads_around();
        (self.picture_effects.iter()).any(|e| e.on && e.kind().is_some_and(reads))
    }

    /// Whether both have the same effects in the same order, whatever their values and
    /// switches: the ramps of the one then go on in the other (`stage_link`'s `geometry`).
    pub fn same_effects(&self, other: &Self) -> bool {
        fn chain(look: &PictureLook) -> impl Iterator<Item = (EffectId, Option<EffectKind>)> {
            look.picture_effects.iter().map(|e| (e.id, e.kind()))
        }
        chain(self).eq(chain(other))
    }
}

/// How a picture blends with what is below it, in menu order (the stage host's numbers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Darken,
    Multiply,
    ColorBurn,
    LinearBurn,
    Lighten,
    Screen,
    ColorDodge,
    Add,
    Overlay,
    SoftLight,
    HardLight,
    VividLight,
    LinearLight,
    PinLight,
    HardMix,
    Difference,
    Exclusion,
    Subtract,
    Divide,
    Hue,
    Saturation,
    Color,
    Luminosity,
    /// What a file or a command holds that is none of these; validation makes it `normal` with
    /// a warning. Written as a name that reads back as this, so writing never fails.
    Invalid,
}

impl BlendMode {
    /// Every mode, in menu order.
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

    /// The value written when absent.
    pub fn is_normal(&self) -> bool {
        *self == Self::Normal
    }
}

/// Anything but a mode's name reads as [`BlendMode::Invalid`], so a show from a newer openLab,
/// or a damaged one, still opens.
impl<'de> Deserialize<'de> for BlendMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let named = |mode: &Self| serde_json::to_value(mode).is_ok_and(|name| name == value);
        Ok(Self::ALL.into_iter().find(named).unwrap_or(Self::Invalid))
    }
}
