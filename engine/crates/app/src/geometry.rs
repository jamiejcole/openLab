// SPDX-License-Identifier: GPL-3.0-or-later

//! The numbers of a Video or Text cue's Geometry tab, and of a Fade cue's that moves one: what each
//! field shows, what it takes and what typing in it changes.

use openlab_core::{
    Axis, CueKind, FadeGeometry, MAX_CROP, MAX_CUE_LAYER, MAX_ROTATION, MAX_SCALE, MAX_TRANSLATION,
    Orientation, RotationType, VideoGeometry,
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
            // A comma is no number, as on the Mac: read as a point, "1,500" would be 1.5.
            _ => text.parse::<f64>().ok().filter(|v| v.is_finite()),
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
        let mut new = *g;
        self.set(&mut new, v);
        Ok((new != *g).then_some(new))
    }

    /// The geometry with this field dragged `up` points from what it is in `g`: one unit a point, a
    /// hundredth for a scale, 0.22 degrees for a turn, held in the field's range. A scale at or
    /// above a hundredth stops there, so a picture is not dragged through nothing and mirrored.
    pub fn dragged(self, g: &VideoGeometry, up: f64) -> VideoGeometry {
        let mut new = *g;
        if let Self::Turn(axis) = self {
            let mut angles = Angles::of(g.orientation);
            // Turned past edge on about Y, X and Z read near 180 and Y on the near side. The same
            // turn read the other way round has Y growing as the picture turns on.
            if axis == Axis::Y && angles.x.abs() > 90.0 {
                angles = Angles {
                    x: angles.x + 180.0,
                    y: 180.0 - angles.y,
                    z: angles.z + 180.0,
                };
            }
            angles.set(axis, turned(angles.get(axis), up));
            new.orientation = angles.orientation();
            return new;
        }
        let step = match self {
            Self::ScaleX | Self::ScaleY => 0.01,
            _ => 1.0,
        };
        let from = self.value(g);
        let (low, high, _) = self.range();
        let mut v = (from + up * step).clamp(low, high);
        if step < 1.0 && from >= SCALE_DRAG_LEAST {
            v = v.max(SCALE_DRAG_LEAST);
        }
        let v = if self == Self::Opacity {
            v.round()
        } else {
            (v * 1000.0).round() / 1000.0
        };
        self.set(&mut new, v);
        new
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

/// How far down a scale is dragged.
const SCALE_DRAG_LEAST: f64 = 0.01;

/// Degrees dragged `up` points, to a tenth.
fn turned(degrees: f64, up: f64) -> f64 {
    let v = (degrees + up * 0.22).clamp(-MAX_ROTATION, MAX_ROTATION);
    (v * 10.0).round() / 10.0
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

/// A value a Fade cue moves its target's picture to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fade {
    Opacity,
    Position,
    Scale,
    Rotation,
}

impl Fade {
    pub const ALL: [Self; 4] = [Self::Opacity, Self::Position, Self::Scale, Self::Rotation];

    pub fn on(self, f: &FadeGeometry) -> bool {
        match self {
            Self::Opacity => f.fade_opacity,
            Self::Position => f.fade_translation,
            Self::Scale => f.fade_scale,
            Self::Rotation => f.fade_rotation,
        }
    }

    pub fn set_on(self, f: &mut FadeGeometry, on: bool) {
        match self {
            Self::Opacity => f.fade_opacity = on,
            Self::Position => f.fade_translation = on,
            Self::Scale => f.fade_scale = on,
            Self::Rotation => f.fade_rotation = on,
        }
    }

    pub fn reset(self, f: &mut FadeGeometry) {
        let start = FadeGeometry::default();
        match self {
            Self::Opacity => f.opacity = start.opacity,
            Self::Position => f.translation = start.translation,
            Self::Scale => f.scale = start.scale,
            Self::Rotation => {
                f.orientation = start.orientation;
                f.rotation = start.rotation;
            }
        }
    }
}

/// A Fade's values as a picture's, for the fields they share with the Geometry tab.
fn as_picture(f: &FadeGeometry) -> VideoGeometry {
    VideoGeometry {
        opacity: f.opacity,
        translation: f.translation,
        scale: f.scale,
        scale_locked: f.scale_locked,
        orientation: f.orientation,
        ..VideoGeometry::default()
    }
}

/// What a Fade's field shows: those it shares with a picture's as there; `Turn` of a single-axis
/// turn is its degrees, as typed.
pub fn fade_text(field: Field, f: &FadeGeometry) -> String {
    match (field, f.rotation_type.axis()) {
        (Field::Turn(_), Some(_)) => number(f.rotation),
        _ => field.text(&as_picture(f)),
    }
}

/// A Fade's values with `text` typed in `field`, or why it is refused.
pub fn fade_typed(
    field: Field,
    f: &FadeGeometry,
    text: &str,
) -> Result<Option<FadeGeometry>, &'static str> {
    if let (Field::Turn(_), Some(_)) = (field, f.rotation_type.axis()) {
        let t = text.trim();
        if t.is_empty() {
            return Ok(None);
        }
        let v: f64 = t.parse().map_err(|_| strings::NOT_A_NUMBER)?;
        if !v.is_finite() || v.abs() > MAX_ROTATION {
            return Err(strings::RANGE_ROTATION);
        }
        let mut new = *f;
        new.rotation = v;
        return Ok((new != *f).then_some(new));
    }
    let Some(picture) = field.typed(&as_picture(f), text)? else {
        return Ok(None);
    };
    let new = with_picture(f, &picture);
    Ok((new != *f).then_some(new))
}

/// A Fade's values with those it shares with a picture's taken from `picture`.
fn with_picture(f: &FadeGeometry, picture: &VideoGeometry) -> FadeGeometry {
    FadeGeometry {
        opacity: picture.opacity,
        translation: picture.translation,
        scale: picture.scale,
        orientation: picture.orientation,
        ..*f
    }
}

/// [`Field::dragged`] of a Fade's value.
pub fn fade_dragged(field: Field, f: &FadeGeometry, up: f64) -> FadeGeometry {
    if let (Field::Turn(_), Some(_)) = (field, f.rotation_type.axis()) {
        return FadeGeometry {
            rotation: turned(f.rotation, up),
            ..*f
        };
    }
    with_picture(f, &field.dragged(&as_picture(f), up))
}

/// Takes the target's own values, so the fade starts from where its picture is.
pub fn take(f: &mut FadeGeometry, from: &VideoGeometry) {
    f.opacity = from.opacity;
    f.translation = from.translation;
    f.scale = from.scale;
    f.scale_locked = from.scale_locked;
    f.orientation = from.orientation;
}

/// The target's picture as the Fade leaves it: its ticked values moved to (or, relative, by)
/// the Fade's.
pub fn applied(f: &FadeGeometry, from: &VideoGeometry, relative: bool) -> VideoGeometry {
    let times = |a: f64, b: f64, high: f64| {
        if a == 0.0 {
            0.0
        } else {
            (a * b).clamp(-high, high)
        }
    };
    let mut g = *from;
    if f.fade_opacity {
        g.opacity = if relative {
            times(from.opacity, f.opacity, 1.0).max(0.0)
        } else {
            f.opacity
        };
    }
    if f.fade_translation {
        g.translation = if relative {
            openlab_core::Pair {
                x: (from.translation.x + f.translation.x).clamp(-MAX_TRANSLATION, MAX_TRANSLATION),
                y: (from.translation.y + f.translation.y).clamp(-MAX_TRANSLATION, MAX_TRANSLATION),
            }
        } else {
            f.translation
        };
    }
    if f.fade_scale {
        g.scale = if relative {
            openlab_core::Pair {
                x: times(from.scale.x, f.scale.x, MAX_SCALE),
                y: times(from.scale.y, f.scale.y, MAX_SCALE),
            }
        } else {
            f.scale
        };
    }
    // A target filling its stage is drawn with the Fade's own placement.
    if from.fill_stage && (f.fade_translation || f.fade_scale || f.fade_rotation) {
        g.fill_stage = false;
    }
    if f.fade_rotation {
        g.orientation = match f.rotation_type.axis() {
            Some(axis) => from
                .orientation
                .then(Orientation::about_axis(axis, f.rotation)),
            None if relative => from.orientation.then(f.orientation),
            None => f.orientation,
        };
    }
    g
}

pub const ROTATION_TYPES: [RotationType; 4] = [
    RotationType::Orientation,
    RotationType::X,
    RotationType::Y,
    RotationType::Z,
];

/// The layer one step of the Layer stepper up (`step` 1) or down (-1) from `layer`, held
/// within the bottom and the top as the Mac's stepper (it does not wrap).
pub fn stepped_layer(layer: u16, step: i32) -> u16 {
    let to = i32::from(layer).saturating_add(step.signum());
    u16::try_from(to.clamp(0, i32::from(MAX_CUE_LAYER))).unwrap_or(layer)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_layer_stepper_stops_at_the_bottom_and_the_top() {
        assert_eq!(stepped_layer(5, 1), 6);
        assert_eq!(stepped_layer(5, -1), 4);
        assert_eq!(stepped_layer(0, -1), 0);
        assert_eq!(stepped_layer(MAX_CUE_LAYER, 1), MAX_CUE_LAYER);
        assert_eq!(stepped_layer(7, 0), 7);
    }

    #[test]
    fn a_dragged_value_stays_in_its_range_and_a_scale_is_never_dragged_through_nothing() {
        let g = VideoGeometry::default();
        assert_eq!(Field::X.dragged(&g, 40.0).translation.x, 40.0);
        assert_eq!(Field::Opacity.dragged(&g, -33.4).opacity, 0.67);
        assert_eq!(Field::Crop(0).dragged(&g, -5.0).crop.top, 0.0);
        let small = Field::ScaleX.dragged(&g, -500.0);
        assert_eq!((small.scale.x, small.scale.y), (0.01, 0.01));
        let turned = Field::Turn(Axis::Z).dragged(&g, 50.0);
        assert_eq!(Field::Turn(Axis::Z).text(&turned), "11");
        // Past edge on about Y, up still turns it on.
        let edge = Field::Turn(Axis::Y).typed(&g, "100").unwrap().unwrap();
        let on = Field::Turn(Axis::Y).dragged(&edge, 50.0);
        assert!(
            on.orientation
                .near(Orientation::about_axis(Axis::Y, 111.0), 1e-6)
        );
    }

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
        assert_eq!(Field::X.typed(&g, "1,500"), Err(strings::NOT_A_NUMBER));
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

    #[test]
    fn a_fade_moves_only_its_ticked_values_and_a_single_axis_turn_takes_any_degrees() {
        let f = FadeGeometry {
            rotation_type: RotationType::Z,
            ..FadeGeometry::default()
        };
        let f = fade_typed(Field::Turn(Axis::Z), &f, "720")
            .unwrap()
            .unwrap();
        assert_eq!(fade_text(Field::Turn(Axis::Z), &f), "720");
        let mut f = fade_typed(Field::Opacity, &f, "50").unwrap().unwrap();
        let from = VideoGeometry::default();
        assert_eq!(applied(&f, &from, false).opacity, 1.0);
        f.fade_opacity = true;
        assert_eq!(applied(&f, &from, false).opacity, 0.5);
        f.translation.x = 10.0;
        f.fade_translation = true;
        let moved = applied(
            &f,
            &VideoGeometry {
                translation: openlab_core::Pair { x: 5.0, y: 0.0 },
                ..from
            },
            true,
        );
        assert_eq!((moved.translation.x, moved.fill_stage), (15.0, false));
    }
}
