// SPDX-License-Identifier: GPL-3.0-or-later

//! The numbers of a Video or Text cue's Geometry tab: what each field shows, what it takes and
//! what typing in it changes.

use openlab_core::{
    Axis, CueKind, MAX_CROP, MAX_CUE_LAYER, MAX_ROTATION, MAX_SCALE, MAX_TRANSLATION, Orientation,
    VideoGeometry,
};

use crate::strings;

/// A field of the tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Layer,
    Opacity,
    X,
    Y,
    ScaleX,
    ScaleY,
    AnchorX,
    AnchorY,
    /// Top, bottom, left, right.
    Crop(usize),
    Turn(Axis),
}

pub fn geometry(kind: &CueKind) -> Option<&VideoGeometry> {
    match kind {
        CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. } => Some(geometry),
        _ => None,
    }
}

pub fn geometry_mut(kind: &mut CueKind) -> Option<&mut VideoGeometry> {
    match kind {
        CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. } => Some(geometry),
        _ => None,
    }
}

/// A number as the fields show it: to a thousandth, no trailing zeros.
pub fn number(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let text = format!("{v:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// A turn read as three angles in degrees, about X, then Y, then Z, each about the stage's own
/// axes. X and Z read within (-180, 180], Y within [-90, 90]; edge on about Y, X reads 0.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Angles {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Angles {
    pub fn of(o: Orientation) -> Self {
        let q = o.normalized();
        let (w, x, y, z) = (q.w, q.x, q.y, q.z);
        let r00 = 1.0 - 2.0 * (y * y + z * z);
        let r01 = 2.0 * (x * y - w * z);
        let r10 = 2.0 * (x * y + w * z);
        let r11 = 1.0 - 2.0 * (x * x + z * z);
        let r20 = 2.0 * (x * z - w * y);
        let r21 = 2.0 * (y * z + w * x);
        let r22 = 1.0 - 2.0 * (x * x + y * y);
        // cos Y from the two terms that keep it exact near edge on.
        let cos_y = r21.hypot(r22);
        let y = (-r20).atan2(cos_y).to_degrees();
        if cos_y < 1e-8 {
            Self {
                x: 0.0,
                y,
                z: (-r01).atan2(r11).to_degrees(),
            }
        } else {
            Self {
                x: r21.atan2(r22).to_degrees(),
                y,
                z: r10.atan2(r00).to_degrees(),
            }
        }
    }

    pub fn orientation(self) -> Orientation {
        Orientation::about_axis(Axis::X, self.x)
            .then(Orientation::about_axis(Axis::Y, self.y))
            .then(Orientation::about_axis(Axis::Z, self.z))
    }

    pub fn get(self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.x,
            Axis::Y => self.y,
            Axis::Z => self.z,
        }
    }

    pub fn set(&mut self, axis: Axis, v: f64) {
        match axis {
            Axis::X => self.x = v,
            Axis::Y => self.y = v,
            Axis::Z => self.z = v,
        }
    }

    /// An angle as its field shows it: within (-180, 180], to a tenth of a degree.
    pub fn text(degrees: f64) -> String {
        if !degrees.is_finite() {
            return "0".to_owned();
        }
        let mut d = degrees % 360.0;
        if d > 180.0 {
            d -= 360.0;
        } else if d <= -180.0 {
            d += 360.0;
        }
        let mut tenths = (d * 10.0).round() / 10.0;
        if tenths == -180.0 {
            tenths = 180.0;
        }
        number(tenths)
    }
}

impl Field {
    pub fn value(self, g: &VideoGeometry) -> f64 {
        match self {
            Self::Layer => f64::from(g.layer),
            Self::Opacity => (g.opacity * 100.0).round(),
            Self::X => g.translation.x,
            Self::Y => g.translation.y,
            Self::ScaleX => g.scale.x,
            Self::ScaleY => g.scale.y,
            Self::AnchorX => g.anchor.x,
            Self::AnchorY => g.anchor.y,
            Self::Crop(edge) => crop(g, edge),
            Self::Turn(axis) => Angles::of(g.orientation).get(axis),
        }
    }

    pub fn text(self, g: &VideoGeometry) -> String {
        match self {
            Self::Layer if g.layer == MAX_CUE_LAYER => strings::LAYER_TOP.to_owned(),
            Self::Layer if g.layer == 0 => strings::LAYER_BOTTOM.to_owned(),
            Self::Turn(axis) => Angles::text(Angles::of(g.orientation).get(axis)),
            _ => number(self.value(g)),
        }
    }

    /// The range a field takes, as the engine enforces it, and what is said when a value is not.
    fn range(self) -> (f64, f64, &'static str) {
        match self {
            Self::Layer => (0.0, f64::from(MAX_CUE_LAYER), strings::RANGE_LAYER),
            Self::Opacity => (0.0, 100.0, strings::RANGE_OPACITY),
            Self::X | Self::Y => (-MAX_TRANSLATION, MAX_TRANSLATION, strings::RANGE_POSITION),
            Self::ScaleX | Self::ScaleY => (-MAX_SCALE, MAX_SCALE, strings::RANGE_SCALE),
            Self::AnchorX | Self::AnchorY => {
                (-MAX_TRANSLATION, MAX_TRANSLATION, strings::RANGE_ANCHOR)
            }
            Self::Crop(_) => (0.0, MAX_CROP, strings::RANGE_CROP),
            Self::Turn(_) => (-MAX_ROTATION, MAX_ROTATION, strings::RANGE_ROTATION),
        }
    }

    /// The geometry with `text` typed in this field, or why it is refused. `None`: no change.
    pub fn typed(
        self,
        g: &VideoGeometry,
        text: &str,
    ) -> Result<Option<VideoGeometry>, &'static str> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let parsed = match self {
            Self::Layer if text.eq_ignore_ascii_case(strings::LAYER_TOP) => {
                Some(f64::from(MAX_CUE_LAYER))
            }
            Self::Layer if text.eq_ignore_ascii_case(strings::LAYER_BOTTOM) => Some(0.0),
            _ => text
                .replace(',', ".")
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite()),
        };
        let mut v = parsed.ok_or(strings::NOT_A_NUMBER)?;
        // Whole percents, as QLab takes them.
        if self == Self::Opacity {
            v = v.round();
        }
        let (low, high, why) = self.range();
        if v < low || v > high || (self == Self::Layer && v.fract() != 0.0) {
            return Err(why);
        }
        let mut new = g.clone();
        self.set(&mut new, v);
        Ok((new != *g).then_some(new))
    }

    /// Sets the field to `v`, a value in range; the scale's other side too while it is locked.
    pub fn set(self, g: &mut VideoGeometry, v: f64) {
        match self {
            // In range, so the cast is exact.
            Self::Layer => g.layer = v.clamp(0.0, f64::from(MAX_CUE_LAYER)) as u16,
            Self::Opacity => g.opacity = v / 100.0,
            Self::X => g.translation.x = v,
            Self::Y => g.translation.y = v,
            Self::ScaleX | Self::ScaleY if g.scale_locked => {
                g.scale.x = v;
                g.scale.y = v;
            }
            Self::ScaleX => g.scale.x = v,
            Self::ScaleY => g.scale.y = v,
            Self::AnchorX => g.anchor.x = v,
            Self::AnchorY => g.anchor.y = v,
            Self::Crop(edge) => match edge {
                0 => g.crop.top = v,
                1 => g.crop.bottom = v,
                2 => g.crop.left = v,
                _ => g.crop.right = v,
            },
            Self::Turn(axis) => {
                let mut angles = Angles::of(g.orientation);
                angles.set(axis, v);
                let turned = angles.orientation();
                // The same turn again changes nothing.
                if !turned.near(g.orientation, 1e-9) {
                    g.orientation = turned;
                }
            }
        }
    }
}

fn crop(g: &VideoGeometry, edge: usize) -> f64 {
    match edge {
        0 => g.crop.top,
        1 => g.crop.bottom,
        2 => g.crop.left,
        _ => g.crop.right,
    }
}

/// What each reset button puts back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    Opacity,
    Position,
    Scale,
    Rotation,
    Crop,
    Anchor,
}

pub fn reset(g: &mut VideoGeometry, what: Reset) {
    let start = VideoGeometry::default();
    match what {
        Reset::Opacity => g.opacity = start.opacity,
        Reset::Position => g.translation = start.translation,
        Reset::Scale => g.scale = start.scale,
        Reset::Rotation => g.orientation = start.orientation,
        Reset::Crop => g.crop = start.crop,
        Reset::Anchor => g.anchor = start.anchor,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn typed_values_are_kept_in_the_engines_ranges_and_turns_read_back_as_typed() {
        let g = VideoGeometry::default();
        assert_eq!(
            Field::Opacity.typed(&g, "12.5").unwrap().unwrap().opacity,
            0.13
        );
        assert_eq!(Field::Opacity.typed(&g, "101"), Err(strings::RANGE_OPACITY));
        assert_eq!(Field::Layer.typed(&g, "2.5"), Err(strings::RANGE_LAYER));
        assert_eq!(Field::Layer.typed(&g, "bottom").unwrap().unwrap().layer, 0);
        assert_eq!(Field::Layer.text(&g), strings::LAYER_TOP);
        assert_eq!(Field::X.typed(&g, "x"), Err(strings::NOT_A_NUMBER));
        assert_eq!(Field::X.typed(&g, "0"), Ok(None));
        let scaled = Field::ScaleY.typed(&g, "2").unwrap().unwrap();
        assert_eq!((scaled.scale.x, scaled.scale.y), (2.0, 2.0));
        let turned = Field::Turn(Axis::Z).typed(&g, "400").unwrap().unwrap();
        assert_eq!(Field::Turn(Axis::Z).text(&turned), "40");
        let tipped = Field::Turn(Axis::X).typed(&turned, "60").unwrap().unwrap();
        assert_eq!(
            (
                Field::Turn(Axis::X).text(&tipped),
                Field::Turn(Axis::Z).text(&tipped)
            ),
            ("60".into(), "40".into())
        );
        assert_eq!(number(-0.0001), "0");
    }
}
