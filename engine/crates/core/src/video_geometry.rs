// SPDX-License-Identifier: GPL-3.0-or-later

//! A Video cue's geometry (VID-04; QLab 5 manual pp. 212-214): how its picture sits on its
//! stage. Either it fills the stage (fit, fill or stretch), or it is drawn at its own pixel
//! size, moved, scaled, turned in 3D about its anchor (seen in perspective) and cropped.
//! Opacity, layer and smoothing apply in both modes.
//!
//! Stored in the Video cue's kind (file format §5) and sent to the stage host with each
//! picture (docs/protocol.md, "Stage host link"); [`quad`] is where the stage host draws it.

use serde::{Deserialize, Serialize};

use crate::video::MAX_STAGE_PIXELS;

/// The highest cue layer: drawn on top of every other layer (p. 213: layers 0 to 1000).
pub const MAX_CUE_LAYER: u16 = 1000;
/// A new Video cue's layer: the top one, as QLab gives a new cue.
pub const DEFAULT_CUE_LAYER: u16 = MAX_CUE_LAYER;
/// Furthest a picture may be moved, or its anchor set, from the centre, in pixels either way.
pub const MAX_TRANSLATION: f64 = 65_536.0;
/// Largest scale either way (a negative scale mirrors the picture).
pub const MAX_SCALE: f64 = 100.0;
/// Largest turn either way, in degrees: a Fade's single-axis turn, a turn's ramp (QLab 5 takes
/// as much in a Fade's single-axis box).
pub const MAX_ROTATION: f64 = 100_000.0;
/// How far a stored orientation's squared length may be from 1 and still be taken as a unit
/// quaternion: any rounding of turns composed in the app or the engine is far inside it.
const ORIENTATION_TOLERANCE: f64 = 1e-6;
/// The eye looking at a stage is this many stage heights in front of its centre: the
/// perspective a picture turned about X or Y is seen in (QLab 5's drawing measured against a
/// pinhole: about 2160 pixels for a 1920 x 1080 stage).
pub const EYE_DISTANCE_HEIGHTS: f64 = 2.0;
/// A corner nearer the eye than this share of its distance is not drawn: a picture turned so
/// far toward the audience is left out rather than blown up past any display.
const NEAREST_DEPTH: f64 = 0.05;

/// One of the stage's axes: x to the right, y up, z toward the audience.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    X,
    Y,
    #[default]
    Z,
}

impl Axis {
    pub fn vector(self) -> [f64; 3] {
        match self {
            Self::X => [1.0, 0.0, 0.0],
            Self::Y => [0.0, 1.0, 0.0],
            Self::Z => [0.0, 0.0, 1.0],
        }
    }
}

/// How a picture is turned: a unit quaternion of a rotation in stage space (x right, y up, z
/// toward the audience; right-handed, so a positive turn about Z is anticlockwise on the stage,
/// about X tips the top edge toward the audience, about Y the right edge away). Kept as a
/// quaternion (QLab 5 manual p. 213) so any number of turns about any axes compose exactly and
/// load back as they were saved.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Orientation {
    pub w: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Default for Orientation {
    fn default() -> Self {
        Self::UPRIGHT
    }
}

impl Orientation {
    /// Not turned.
    pub const UPRIGHT: Self = Self {
        w: 1.0,
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    /// A turn of `degrees` about `axis` (a unit vector).
    pub fn about(axis: [f64; 3], degrees: f64) -> Self {
        let (sin, cos) = (degrees.to_radians() / 2.0).sin_cos();
        Self {
            w: cos,
            x: axis[0] * sin,
            y: axis[1] * sin,
            z: axis[2] * sin,
        }
    }

    /// A turn of `degrees` about one of the stage's axes.
    pub fn about_axis(axis: Axis, degrees: f64) -> Self {
        Self::about(axis.vector(), degrees)
    }

    /// `self`, then `after` (both about the stage's own axes), of length 1.
    pub fn then(self, after: Self) -> Self {
        let (a, b) = (after, self);
        Self {
            w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
            x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        }
        .normalized()
    }

    /// The turn that undoes this one.
    pub fn inverse(self) -> Self {
        Self {
            w: self.w,
            x: -self.x,
            y: -self.y,
            z: -self.z,
        }
    }

    fn norm_squared(self) -> f64 {
        self.w * self.w + self.x * self.x + self.y * self.y + self.z * self.z
    }

    /// Of length 1 (upright when it has no length or is not finite).
    pub fn normalized(self) -> Self {
        let n = self.norm_squared().sqrt();
        if !n.is_finite() || n < 1e-12 {
            return Self::UPRIGHT;
        }
        Self {
            w: self.w / n,
            x: self.x / n,
            y: self.y / n,
            z: self.z / n,
        }
    }

    /// Whether it is a unit quaternion of finite numbers.
    pub fn is_valid(self) -> bool {
        [self.w, self.x, self.y, self.z]
            .iter()
            .all(|v| v.is_finite())
            && (self.norm_squared() - 1.0).abs() <= ORIENTATION_TOLERANCE
    }

    /// Where it takes the point `v`.
    pub fn rotate(self, v: [f64; 3]) -> [f64; 3] {
        let (w, x, y, z) = (self.w, self.x, self.y, self.z);
        // v + 2w (q × v) + 2 q × (q × v), q its vector part.
        let c = [
            y * v[2] - z * v[1],
            z * v[0] - x * v[2],
            x * v[1] - y * v[0],
        ];
        let cc = [
            y * c[2] - z * c[1],
            z * c[0] - x * c[2],
            x * c[1] - y * c[0],
        ];
        [
            v[0] + 2.0 * (w * c[0] + cc[0]),
            v[1] + 2.0 * (w * c[1] + cc[1]),
            v[2] + 2.0 * (w * c[2] + cc[2]),
        ]
    }

    /// The same turn as one turn about one axis, the shorter way round: the axis (a unit
    /// vector) and 0 to 180 degrees. No turn is 0 degrees about Z.
    pub fn axis_angle(self) -> ([f64; 3], f64) {
        let q = if self.w < 0.0 {
            Self {
                w: -self.w,
                x: -self.x,
                y: -self.y,
                z: -self.z,
            }
        } else {
            self
        }
        .normalized();
        let s = (q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
        if s < 1e-12 {
            return (Axis::Z.vector(), 0.0);
        }
        let degrees = (2.0 * s.atan2(q.w)).to_degrees();
        ([q.x / s, q.y / s, q.z / s], degrees)
    }

    /// The shortest turn from `self` to `to` about one fixed stage axis: the axis and 0 to 180
    /// degrees, so that `Turn { base: self, axis }.at(degrees)` is `to` (QLab 5 manual p. 243:
    /// a 3D fade never passes through more than 180 degrees).
    pub fn shortest_to(self, to: Self) -> ([f64; 3], f64) {
        self.inverse().then(to).axis_angle()
    }

    /// Nearly the same turn: each part within `tolerance`, either sign of the quaternion.
    pub fn near(self, other: Self, tolerance: f64) -> bool {
        let close = |s: f64| {
            (self.w - s * other.w).abs() <= tolerance
                && (self.x - s * other.x).abs() <= tolerance
                && (self.y - s * other.y).abs() <= tolerance
                && (self.z - s * other.z).abs() <= tolerance
        };
        close(1.0) || close(-1.0)
    }
}

/// A picture turning about one fixed stage axis from `base` (a Fade's turn, VID-05): turned
/// `degrees`, it is `base` then a turn of `degrees` about `axis`. A Fade's rotation is one such
/// turn whose angle its ramp moves: the shortest way to a 3D orientation (a slerp), or a typed
/// number of degrees about one axis.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    pub base: Orientation,
    /// A unit vector.
    pub axis: [f64; 3],
}

impl Turn {
    /// No turn from `base`.
    pub fn from(base: Orientation) -> Self {
        Self {
            base,
            axis: Axis::Z.vector(),
        }
    }

    pub fn at(&self, degrees: f64) -> Orientation {
        self.base.then(Orientation::about(self.axis, degrees))
    }

    /// Its base is a unit quaternion and its axis a unit vector, of finite numbers.
    pub fn is_valid(&self) -> bool {
        let [x, y, z] = self.axis;
        self.base.is_valid()
            && [x, y, z].iter().all(|v| v.is_finite())
            && ((x * x + y * y + z * z) - 1.0).abs() <= ORIENTATION_TOLERANCE
    }
}

/// How a Fade turns a Video target (QLab 5 manual p. 243; its OSC rotation types 0-3): to a 3D
/// orientation the shortest way, or a number of degrees about one axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RotationType {
    #[default]
    Orientation,
    X,
    Y,
    Z,
}

impl RotationType {
    /// The one axis a single-axis type turns about.
    pub fn axis(self) -> Option<Axis> {
        match self {
            Self::Orientation => None,
            Self::X => Some(Axis::X),
            Self::Y => Some(Axis::Y),
            Self::Z => Some(Axis::Z),
        }
    }
}
/// Most pixels cropped from one edge: the largest picture side.
pub const MAX_CROP: f64 = MAX_STAGE_PIXELS as f64;

/// How a picture fills its stage in fill-stage mode (p. 212).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FillStyle {
    /// As large as the stage allows with its shape kept; what is left of the stage shows what
    /// is below.
    #[default]
    Fit,
    /// Covers the stage with its shape kept; what overflows is not drawn.
    Fill,
    /// Takes the stage's shape.
    Stretch,
}

/// A pair of numbers: a position in pixels or a scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pair {
    pub x: f64,
    pub y: f64,
}

/// Pixels cut off each edge of the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Crop {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
}

/// A Video cue's geometry. Stored as fields of the cue's kind; a field missing from a file is
/// its default.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, from = "StoredGeometry")]
pub struct VideoGeometry {
    /// Fill the stage in `fill_style` (true), or draw the picture at its own size placed by
    /// the custom fields (false).
    pub fill_stage: bool,
    pub fill_style: FillStyle,
    /// Where the anchor is moved to, in stage pixels from the stage's centre, y up
    /// (±[`MAX_TRANSLATION`]). Custom mode only.
    pub translation: Pair,
    /// Times the picture's own pixel size, ±[`MAX_SCALE`]. Custom mode only.
    pub scale: Pair,
    /// The scale's x and y are edited together (the app keeps them equal).
    pub scale_locked: bool,
    /// How it is turned about its anchor (drawn in perspective). Custom mode only.
    pub orientation: Orientation,
    /// Pixels of the picture cut off each edge, 0 to [`MAX_CROP`]. Custom mode only.
    pub crop: Crop,
    /// The point the picture is scaled and rotated about and moved by, in picture pixels from
    /// its centre, y up (±[`MAX_TRANSLATION`]). Custom mode only.
    pub anchor: Pair,
    /// 0 (transparent) to 1 (opaque); the picture's own transparency is kept at 1.
    pub opacity: f64,
    /// Stacking among the cues on its stage, 0 (bottom) to [`MAX_CUE_LAYER`] (top).
    pub layer: u16,
    /// Smooth scaling (true) or nearest-neighbour, hard pixel edges (false).
    pub smooth: bool,
}

impl Default for VideoGeometry {
    fn default() -> Self {
        Self {
            fill_stage: true,
            fill_style: FillStyle::Fit,
            translation: Pair { x: 0.0, y: 0.0 },
            scale: Pair { x: 1.0, y: 1.0 },
            scale_locked: true,
            orientation: Orientation::UPRIGHT,
            crop: Crop::default(),
            anchor: Pair { x: 0.0, y: 0.0 },
            opacity: 1.0,
            layer: DEFAULT_CUE_LAYER,
            smooth: true,
        }
    }
}

/// A Video cue's geometry as a file holds it: its `orientation`, or (in a file written before
/// pictures turned in 3D) a `rotation` in degrees anticlockwise on the stage, read as that turn
/// about Z.
#[derive(Deserialize)]
#[serde(default)]
struct StoredGeometry {
    fill_stage: bool,
    fill_style: FillStyle,
    translation: Pair,
    scale: Pair,
    scale_locked: bool,
    orientation: Option<Orientation>,
    rotation: Option<f64>,
    crop: Crop,
    anchor: Pair,
    opacity: f64,
    layer: u16,
    smooth: bool,
}

impl Default for StoredGeometry {
    fn default() -> Self {
        let g = VideoGeometry::default();
        Self {
            fill_stage: g.fill_stage,
            fill_style: g.fill_style,
            translation: g.translation,
            scale: g.scale,
            scale_locked: g.scale_locked,
            orientation: None,
            rotation: None,
            crop: g.crop,
            anchor: g.anchor,
            opacity: g.opacity,
            layer: g.layer,
            smooth: g.smooth,
        }
    }
}

impl From<StoredGeometry> for VideoGeometry {
    fn from(s: StoredGeometry) -> Self {
        let orientation = match (s.orientation, s.rotation) {
            (Some(o), _) => o,
            (None, Some(degrees)) if degrees.is_finite() => {
                Orientation::about_axis(Axis::Z, degrees)
            }
            (None, _) => Orientation::UPRIGHT,
        };
        Self {
            fill_stage: s.fill_stage,
            fill_style: s.fill_style,
            translation: s.translation,
            scale: s.scale,
            scale_locked: s.scale_locked,
            orientation,
            crop: s.crop,
            anchor: s.anchor,
            opacity: s.opacity,
            layer: s.layer,
            smooth: s.smooth,
        }
    }
}

/// One numeric field of the geometry: its stored name and its range.
struct Field {
    name: &'static str,
    min: f64,
    max: f64,
}

const TRANSLATION_X: Field = Field::pm("translation.x", MAX_TRANSLATION);
const TRANSLATION_Y: Field = Field::pm("translation.y", MAX_TRANSLATION);
const SCALE_X: Field = Field::pm("scale.x", MAX_SCALE);
const SCALE_Y: Field = Field::pm("scale.y", MAX_SCALE);
const ROTATION: Field = Field::pm("rotation", MAX_ROTATION);
const CROP_TOP: Field = Field::up("crop.top", MAX_CROP);
const CROP_BOTTOM: Field = Field::up("crop.bottom", MAX_CROP);
const CROP_LEFT: Field = Field::up("crop.left", MAX_CROP);
const CROP_RIGHT: Field = Field::up("crop.right", MAX_CROP);
const ANCHOR_X: Field = Field::pm("anchor.x", MAX_TRANSLATION);
const ANCHOR_Y: Field = Field::pm("anchor.y", MAX_TRANSLATION);
const OPACITY: Field = Field::up("opacity", 1.0);

impl Field {
    const fn pm(name: &'static str, max: f64) -> Self {
        Self {
            name,
            min: -max,
            max,
        }
    }

    const fn up(name: &'static str, max: f64) -> Self {
        Self {
            name,
            min: 0.0,
            max,
        }
    }

    fn ok(&self, v: f64) -> bool {
        v.is_finite() && (self.min..=self.max).contains(&v)
    }
}

impl VideoGeometry {
    /// Each number with its range, mutable.
    fn numbers(&mut self) -> [(&mut f64, Field, f64); 11] {
        let d = Self::default();
        [
            (&mut self.translation.x, TRANSLATION_X, d.translation.x),
            (&mut self.translation.y, TRANSLATION_Y, d.translation.y),
            (&mut self.scale.x, SCALE_X, d.scale.x),
            (&mut self.scale.y, SCALE_Y, d.scale.y),
            (&mut self.crop.top, CROP_TOP, 0.0),
            (&mut self.crop.bottom, CROP_BOTTOM, 0.0),
            (&mut self.crop.left, CROP_LEFT, 0.0),
            (&mut self.crop.right, CROP_RIGHT, 0.0),
            (&mut self.anchor.x, ANCHOR_X, d.anchor.x),
            (&mut self.anchor.y, ANCHOR_Y, d.anchor.y),
            (&mut self.opacity, OPACITY, d.opacity),
        ]
    }

    /// The stored names of the fields outside their ranges (a number that is not finite too).
    pub fn out_of_range(&self) -> Vec<&'static str> {
        let mut copy = *self;
        let mut bad: Vec<&'static str> = copy
            .numbers()
            .into_iter()
            .filter(|(v, f, _)| !f.ok(**v))
            .map(|(_, f, _)| f.name)
            .collect();
        if !self.orientation.is_valid() {
            bad.push("orientation");
        }
        if self.layer > MAX_CUE_LAYER {
            bad.push("layer");
        }
        bad
    }

    /// Whether every field is within its range.
    pub fn is_valid(&self) -> bool {
        self.out_of_range().is_empty()
    }

    /// Puts every field within its range: a number beyond it at its end, one that is not
    /// finite at its default. Returns the names of the fields changed.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        for (v, f, default) in self.numbers() {
            if f.ok(*v) {
                continue;
            }
            *v = if v.is_finite() {
                v.clamp(f.min, f.max)
            } else {
                default
            };
            changed.push(f.name);
        }
        if !self.orientation.is_valid() {
            // Of length 1 where it has a length and finite parts; upright otherwise.
            self.orientation = self.orientation.normalized();
            changed.push("orientation");
        }
        if self.layer > MAX_CUE_LAYER {
            self.layer = MAX_CUE_LAYER;
            changed.push("layer");
        }
        changed
    }
}

/// One value of a picture's geometry that a Fade cue moves (VID-05; QLab 5 manual p. 243:
/// opacity, position, scale and rotation; a crop is not faded).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureParam {
    Opacity,
    TranslationX,
    TranslationY,
    ScaleX,
    ScaleY,
    Rotation,
}

impl PictureParam {
    pub const ALL: [Self; 6] = [
        Self::Opacity,
        Self::TranslationX,
        Self::TranslationY,
        Self::ScaleX,
        Self::ScaleY,
        Self::Rotation,
    ];

    fn field(self) -> Field {
        match self {
            Self::Opacity => OPACITY,
            Self::TranslationX => TRANSLATION_X,
            Self::TranslationY => TRANSLATION_Y,
            Self::ScaleX => SCALE_X,
            Self::ScaleY => SCALE_Y,
            Self::Rotation => ROTATION,
        }
    }

    /// Whether `v` is a value this parameter may hold (finite and within its range).
    pub fn ok(self, v: f64) -> bool {
        self.field().ok(v)
    }

    /// `v` within this parameter's range (not finite: its untouched value).
    pub fn clamp(self, v: f64) -> f64 {
        let f = self.field();
        if v.is_finite() {
            v.clamp(f.min, f.max)
        } else {
            self.of(&VideoGeometry::default())
        }
    }

    /// Its value in `geometry`. `Rotation` is the angle of a Fade's [`Turn`] from where the
    /// picture was when it began: a geometry of its own has none.
    pub fn of(self, geometry: &VideoGeometry) -> f64 {
        match self {
            Self::Opacity => geometry.opacity,
            Self::TranslationX => geometry.translation.x,
            Self::TranslationY => geometry.translation.y,
            Self::ScaleX => geometry.scale.x,
            Self::ScaleY => geometry.scale.y,
            Self::Rotation => 0.0,
        }
    }

    /// Sets its value in `geometry`; `turn` is what a `Rotation` angle turns (none: the
    /// orientation is left as it is).
    pub fn set(self, geometry: &mut VideoGeometry, v: f64, turn: Option<&Turn>) {
        let slot = match self {
            Self::Opacity => &mut geometry.opacity,
            Self::TranslationX => &mut geometry.translation.x,
            Self::TranslationY => &mut geometry.translation.y,
            Self::ScaleX => &mut geometry.scale.x,
            Self::ScaleY => &mut geometry.scale.y,
            Self::Rotation => {
                if let Some(turn) = turn {
                    geometry.orientation = turn.at(v);
                }
                return;
            }
        };
        *slot = v;
    }

    /// Where a relative fade by `by` takes a value that is `from` (QLab 5 manual p. 246):
    /// opacity and scale are multiplied by it, position and rotation have it added, within the
    /// parameter's range. `None` for a multiplied value at 0, which a relative fade leaves alone
    /// (as a silent level stays silent).
    pub fn relative(self, from: f64, by: f64) -> Option<f64> {
        match self {
            Self::Opacity | Self::ScaleX | Self::ScaleY if from == 0.0 => None,
            Self::Opacity | Self::ScaleX | Self::ScaleY => Some(self.clamp(from * by)),
            Self::TranslationX | Self::TranslationY | Self::Rotation => Some(self.clamp(from + by)),
        }
    }
}

/// What a Fade cue does to a Video cue's picture (VID-05; QLab 5 manual pp. 242-243, 246): each
/// ticked value fades to its value (absolute) or by it (relative: opacity and scale times it,
/// position and rotation plus it). An unticked value is kept, unused, for when it is ticked
/// again. A field missing from a file is its default: nothing ticked, the values of an untouched
/// picture. Ranges are a Video cue's own.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FadeGeometry {
    pub fade_opacity: bool,
    /// 0 to 1.
    pub opacity: f64,
    pub fade_translation: bool,
    /// Pixels, ±[`MAX_TRANSLATION`].
    pub translation: Pair,
    pub fade_scale: bool,
    /// ±[`MAX_SCALE`].
    pub scale: Pair,
    /// The app edits `scale.x` and `scale.y` together.
    pub scale_locked: bool,
    pub fade_rotation: bool,
    /// To a 3D orientation, or a number of degrees about one axis.
    pub rotation_type: RotationType,
    /// The orientation a 3D turn goes to (absolute) or turns the picture by (relative).
    pub orientation: Orientation,
    /// A single-axis turn's degrees, ±[`MAX_ROTATION`].
    pub rotation: f64,
}

impl Default for FadeGeometry {
    fn default() -> Self {
        let g = VideoGeometry::default();
        Self {
            fade_opacity: false,
            opacity: g.opacity,
            fade_translation: false,
            translation: g.translation,
            fade_scale: false,
            scale: g.scale,
            scale_locked: true,
            fade_rotation: false,
            rotation_type: RotationType::Orientation,
            orientation: Orientation::UPRIGHT,
            rotation: 0.0,
        }
    }
}

/// Where a Fade turns its target's picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TurnTarget {
    /// To this orientation (absolute 3D), the shortest way.
    To(Orientation),
    /// By this turn (relative 3D) applied after the picture's own, the shortest way.
    By(Orientation),
    /// This many degrees about one axis from where it is (either mode), the long way if asked.
    About(Axis, f64),
}

impl TurnTarget {
    /// The turn a picture standing at `from` makes: about which axis from there, and how many
    /// degrees.
    pub fn turn(self, from: Orientation) -> (Turn, f64) {
        let (axis, degrees) = match self {
            Self::To(to) => from.shortest_to(to),
            Self::By(by) => by.axis_angle(),
            Self::About(axis, degrees) => (axis.vector(), degrees),
        };
        (Turn { base: from, axis }, degrees)
    }
}

impl FadeGeometry {
    /// Each number with its parameter, mutable.
    fn numbers(&mut self) -> [(&mut f64, PictureParam); 6] {
        [
            (&mut self.opacity, PictureParam::Opacity),
            (&mut self.translation.x, PictureParam::TranslationX),
            (&mut self.translation.y, PictureParam::TranslationY),
            (&mut self.scale.x, PictureParam::ScaleX),
            (&mut self.scale.y, PictureParam::ScaleY),
            (&mut self.rotation, PictureParam::Rotation),
        ]
    }

    /// Whether any value is ticked to be faded.
    pub fn any(&self) -> bool {
        self.fade_opacity || self.fade_translation || self.fade_scale || self.fade_rotation
    }

    /// The ticked values but the turn ([`Self::turn_target`]), by parameter, in parameter order.
    pub fn targets(&self) -> Vec<(PictureParam, f64)> {
        let mut copy = *self;
        let ticked = [
            self.fade_opacity,
            self.fade_translation,
            self.fade_translation,
            self.fade_scale,
            self.fade_scale,
            false,
        ];
        copy.numbers()
            .into_iter()
            .zip(ticked)
            .filter(|(_, on)| *on)
            .map(|((v, p), _)| (p, *v))
            .collect()
    }

    /// Where a ticked rotation turns the picture (QLab 5 manual pp. 243, 246-247): a 3D
    /// orientation the shortest way, to it (absolute) or by it after the picture's own turn
    /// (relative); a single axis by its degrees from where the picture is, in either mode.
    pub fn turn_target(&self, relative: bool) -> Option<TurnTarget> {
        if !self.fade_rotation {
            return None;
        }
        Some(match self.rotation_type.axis() {
            Some(axis) => TurnTarget::About(axis, self.rotation),
            None if relative => TurnTarget::By(self.orientation),
            None => TurnTarget::To(self.orientation),
        })
    }

    /// Puts every value within its range: one beyond it at its end, one that is not finite at
    /// its default. Returns the names of the values changed.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        for (v, p) in self.numbers() {
            if !p.ok(*v) {
                *v = p.clamp(*v);
                changed.push(fade_field(p));
            }
        }
        if !self.orientation.is_valid() {
            self.orientation = self.orientation.normalized();
            changed.push("geometry.orientation");
        }
        changed
    }
}

/// A Fade cue's geometry field's name in warnings.
fn fade_field(p: PictureParam) -> &'static str {
    match p {
        PictureParam::Opacity => "geometry.opacity",
        PictureParam::TranslationX => "geometry.translation.x",
        PictureParam::TranslationY => "geometry.translation.y",
        PictureParam::ScaleX => "geometry.scale.x",
        PictureParam::ScaleY => "geometry.scale.y",
        PictureParam::Rotation => "geometry.rotation",
    }
}

/// A geometry value moving (a Fade cue's ramp, VID-05): `from` on sample `at` to `to` on
/// `at + frames` along `curve` (a falling move traces the rising curve backwards), then `to`;
/// 0 frames is `to` from `at` on. The engine, the stage host and the link read it by the one
/// formula, the cue engine's for gains.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PictureRamp {
    pub from: f64,
    pub to: f64,
    pub at: u64,
    pub frames: u64,
    pub curve: crate::fade_curve::RampCurve,
    /// A `rotation` ramp's turn: the picture's orientation is this turned by the ramp's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
    /// A Fade's path (VID-05): the value follows it from `at` (coming onto it from `from`)
    /// instead of going to `to` along `curve`; `to` is where it ends (its last point).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<crate::fade_path::PathRamp>,
}

impl PictureRamp {
    /// Holds `v` from sample `at`.
    pub fn held(v: f64, at: u64) -> Self {
        Self {
            from: v,
            to: v,
            at,
            frames: 0,
            curve: crate::fade_curve::RampCurve::LINEAR,
            turn: None,
            path: None,
        }
    }

    /// The value on sample `t` (its start value before it starts).
    pub fn value(&self, t: u64) -> f64 {
        if self.frames == 0 && t >= self.at {
            return self.to;
        }
        if let Some(path) = &self.path {
            if t < self.at {
                return self.from;
            }
            return path.value(self.from, t - self.at);
        }
        self.curve
            .value(self.from, self.to, t.saturating_sub(self.at), self.frames)
    }

    /// Whether both ends are values `param` may hold, its turn (if any) is one and its path
    /// (if any) holds together.
    pub fn ok(&self, param: PictureParam) -> bool {
        param.ok(self.from)
            && param.ok(self.to)
            && self.turn.as_ref().is_none_or(Turn::is_valid)
            && self
                .path
                .as_ref()
                .is_none_or(crate::fade_path::PathRamp::is_valid)
    }
}

/// Where a picture is drawn on its stage: the corners of the (cropped) picture in stage pixels
/// from the stage's top left, y down, in the order top left, top right, bottom left, bottom
/// right of the picture, as the eye sees them; each corner's depth `w` (1 on the stage's own
/// plane, more for a corner turned away from the audience, less for one turned toward it),
/// which a drawing interpolates the texture by so a turned picture is seen in perspective; and
/// the part of the picture's texture they show (`[u0, v0, u1, v1]`, fractions from its top
/// left).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub corners: [[f64; 2]; 4],
    pub w: [f64; 4],
    pub uv: [f64; 4],
}

impl Quad {
    /// A quad flat on the stage's plane.
    pub fn flat(corners: [[f64; 2]; 4], uv: [f64; 4]) -> Self {
        Self {
            corners,
            w: [1.0; 4],
            uv,
        }
    }
}

/// Where a picture of `picture` pixels with `geometry` is drawn on a stage of `stage` pixels.
/// `None` when nothing of it is drawn: a picture or stage of no size, a crop that leaves
/// nothing, or a picture turned so a corner comes nearer the eye than [`NEAREST_DEPTH`] of its
/// distance (or behind it). Pure maths: the stage host draws this quad and the app's preview
/// draws the same; tests check it for every mode.
pub fn quad(geometry: &VideoGeometry, picture: (u32, u32), stage: (u32, u32)) -> Option<Quad> {
    let (pw, ph) = (f64::from(picture.0), f64::from(picture.1));
    let (sw, sh) = (f64::from(stage.0), f64::from(stage.1));
    if pw <= 0.0 || ph <= 0.0 || sw <= 0.0 || sh <= 0.0 {
        return None;
    }
    if geometry.fill_stage {
        let (w, h) = match geometry.fill_style {
            FillStyle::Fit => {
                let s = (sw / pw).min(sh / ph);
                (pw * s, ph * s)
            }
            FillStyle::Fill => {
                let s = (sw / pw).max(sh / ph);
                (pw * s, ph * s)
            }
            FillStyle::Stretch => (sw, sh),
        };
        let (x0, y0) = ((sw - w) / 2.0, (sh - h) / 2.0);
        let (x1, y1) = (x0 + w, y0 + h);
        return Some(Quad::flat(
            [[x0, y0], [x1, y0], [x0, y1], [x1, y1]],
            [0.0, 0.0, 1.0, 1.0],
        ));
    }
    // Custom: the picture's own pixels, centre at the origin, y up.
    let c = geometry.crop;
    let (left, right) = (-pw / 2.0 + c.left.max(0.0), pw / 2.0 - c.right.max(0.0));
    let (bottom, top) = (-ph / 2.0 + c.bottom.max(0.0), ph / 2.0 - c.top.max(0.0));
    if right <= left || top <= bottom {
        return None;
    }
    let a = geometry.anchor;
    let turn = geometry.orientation;
    let eye = EYE_DISTANCE_HEIGHTS * sh;
    let place = |x: f64, y: f64| {
        // Scaled and turned about the anchor, then the anchor moved by the translation.
        let (dx, dy) = ((x - a.x) * geometry.scale.x, (y - a.y) * geometry.scale.y);
        let [rx, ry, rz] = turn.rotate([dx, dy, 0.0]);
        let (x, y) = (
            rx + a.x + geometry.translation.x,
            ry + a.y + geometry.translation.y,
        );
        // Seen from the eye in front of the stage's centre: a point nearer it is larger.
        let depth = (eye - rz) / eye;
        // Stage pixels from the top left, y down.
        ([sw / 2.0 + x / depth, sh / 2.0 - y / depth], depth)
    };
    let placed = [
        place(left, top),
        place(right, top),
        place(left, bottom),
        place(right, bottom),
    ];
    if placed
        .iter()
        .any(|(p, d)| d.is_nan() || *d < NEAREST_DEPTH || !p[0].is_finite() || !p[1].is_finite())
    {
        return None;
    }
    Some(Quad {
        corners: placed.map(|(p, _)| p),
        w: placed.map(|(_, d)| d),
        uv: [
            (left + pw / 2.0) / pw,
            (ph / 2.0 - top) / ph,
            (right + pw / 2.0) / pw,
            (ph / 2.0 - bottom) / ph,
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom() -> VideoGeometry {
        VideoGeometry {
            fill_stage: false,
            ..VideoGeometry::default()
        }
    }

    fn fill(style: FillStyle) -> VideoGeometry {
        VideoGeometry {
            fill_style: style,
            ..VideoGeometry::default()
        }
    }

    fn close(a: [[f64; 2]; 4], b: [[f64; 2]; 4]) -> bool {
        a.iter()
            .flatten()
            .zip(b.iter().flatten())
            .all(|(x, y)| (x - y).abs() < 1e-9)
    }

    /// The rect a quad covers when it is not rotated: (x0, y0, x1, y1).
    fn rect(q: Quad) -> [f64; 4] {
        [
            q.corners[0][0],
            q.corners[0][1],
            q.corners[3][0],
            q.corners[3][1],
        ]
    }

    #[test]
    fn fit_shows_the_whole_picture_as_large_as_the_stage_allows_for_every_shape() {
        let stage = (1920, 1080);
        // Wider than the stage: bars above and below.
        assert_eq!(
            rect(quad(&fill(FillStyle::Fit), (3840, 1080), stage).unwrap()),
            [0.0, 270.0, 1920.0, 810.0]
        );
        // Taller: bars at the sides.
        assert_eq!(
            rect(quad(&fill(FillStyle::Fit), (1080, 1920), stage).unwrap()),
            [960.0 - 303.75, 0.0, 960.0 + 303.75, 1080.0]
        );
        // The same shape, smaller: scaled up to the whole stage.
        assert_eq!(
            rect(quad(&fill(FillStyle::Fit), (640, 360), stage).unwrap()),
            [0.0, 0.0, 1920.0, 1080.0]
        );
    }

    #[test]
    fn fill_covers_the_stage_and_lets_the_overflow_go_for_every_shape() {
        let stage = (1920, 1080);
        assert_eq!(
            rect(quad(&fill(FillStyle::Fill), (3840, 1080), stage).unwrap()),
            [-960.0, 0.0, 2880.0, 1080.0]
        );
        let tall = rect(quad(&fill(FillStyle::Fill), (1080, 1920), stage).unwrap());
        assert_eq!([tall[0], tall[2]], [0.0, 1920.0]);
        assert!(tall[1] < 0.0 && tall[3] > 1080.0);
        assert_eq!(
            rect(quad(&fill(FillStyle::Fill), (640, 360), stage).unwrap()),
            [0.0, 0.0, 1920.0, 1080.0]
        );
    }

    #[test]
    fn stretch_takes_the_stage_shape_for_every_shape() {
        for picture in [(3840, 1080), (1080, 1920), (640, 360), (1, 1)] {
            let q = quad(&fill(FillStyle::Stretch), picture, (1920, 1080)).unwrap();
            assert_eq!(rect(q), [0.0, 0.0, 1920.0, 1080.0]);
            assert_eq!(q.uv, [0.0, 0.0, 1.0, 1.0]);
        }
    }

    #[test]
    fn custom_draws_the_picture_at_its_own_size_in_the_middle() {
        let q = quad(&custom(), (640, 360), (1920, 1080)).unwrap();
        assert_eq!(rect(q), [640.0, 360.0, 1280.0, 720.0]);
    }

    #[test]
    fn translation_moves_right_and_up() {
        let g = VideoGeometry {
            translation: Pair { x: 100.0, y: 50.0 },
            ..custom()
        };
        let q = quad(&g, (640, 360), (1920, 1080)).unwrap();
        assert_eq!(rect(q), [740.0, 310.0, 1380.0, 670.0]);
    }

    #[test]
    fn scale_is_about_the_anchor_and_x_and_y_may_differ() {
        let g = VideoGeometry {
            scale: Pair { x: 2.0, y: 0.5 },
            ..custom()
        };
        let q = quad(&g, (100, 100), (1000, 1000)).unwrap();
        assert_eq!(rect(q), [400.0, 475.0, 600.0, 525.0]);
        // About the top-left corner: that corner stays put.
        let g = VideoGeometry {
            scale: Pair { x: 2.0, y: 2.0 },
            anchor: Pair { x: -50.0, y: 50.0 },
            ..custom()
        };
        let q = quad(&g, (100, 100), (1000, 1000)).unwrap();
        assert_eq!(rect(q), [450.0, 450.0, 650.0, 650.0]);
    }

    #[test]
    fn rotation_turns_about_the_anchor() {
        // A quarter turn anticlockwise about the centre: the top left corner goes to the
        // bottom left.
        let g = VideoGeometry {
            orientation: Orientation::about_axis(Axis::Z, 90.0),
            ..custom()
        };
        let q = quad(&g, (200, 100), (1000, 1000)).unwrap();
        assert!(close(
            q.corners,
            [
                [450.0, 600.0],
                [450.0, 400.0],
                [550.0, 600.0],
                [550.0, 400.0]
            ]
        ));
        // About its right edge's middle: that point stays put.
        let g = VideoGeometry {
            orientation: Orientation::about_axis(Axis::Z, 180.0),
            anchor: Pair { x: 100.0, y: 0.0 },
            ..custom()
        };
        let q = quad(&g, (200, 100), (1000, 1000)).unwrap();
        assert!(close(
            q.corners,
            [
                [800.0, 550.0],
                [600.0, 550.0],
                [800.0, 450.0],
                [600.0, 450.0]
            ]
        ));
    }

    #[test]
    fn crop_cuts_pixels_off_each_edge_and_shows_only_what_is_left() {
        let g = VideoGeometry {
            crop: Crop {
                top: 10.0,
                bottom: 20.0,
                left: 30.0,
                right: 40.0,
            },
            ..custom()
        };
        let q = quad(&g, (200, 100), (1000, 1000)).unwrap();
        assert_eq!(rect(q), [430.0, 460.0, 560.0, 530.0]);
        assert!(close(
            [[q.uv[0], q.uv[1]], [q.uv[2], q.uv[3]], [0.0; 2], [0.0; 2]],
            [[0.15, 0.1], [0.8, 0.8], [0.0; 2], [0.0; 2]]
        ));
        // Crop that leaves nothing draws nothing.
        let g = VideoGeometry {
            crop: Crop {
                left: 120.0,
                right: 80.0,
                ..Crop::default()
            },
            ..custom()
        };
        assert_eq!(quad(&g, (200, 100), (1000, 1000)), None);
    }

    #[test]
    fn fill_stage_ignores_the_custom_fields() {
        let g = VideoGeometry {
            translation: Pair { x: 500.0, y: 0.0 },
            orientation: Orientation::about_axis(Axis::X, 45.0),
            crop: Crop {
                top: 50.0,
                ..Crop::default()
            },
            ..VideoGeometry::default()
        };
        assert_eq!(
            quad(&g, (1920, 1080), (1920, 1080)),
            quad(&VideoGeometry::default(), (1920, 1080), (1920, 1080))
        );
    }

    #[test]
    fn nothing_of_no_size_is_drawn() {
        assert_eq!(quad(&custom(), (0, 10), (10, 10)), None);
        assert_eq!(quad(&custom(), (10, 10), (10, 0)), None);
    }

    #[test]
    fn ranges_are_checked_and_repaired_field_by_field() {
        assert!(VideoGeometry::default().is_valid());
        let mut g = VideoGeometry {
            opacity: 1.5,
            layer: 1001,
            orientation: Orientation {
                w: f64::NAN,
                ..Orientation::UPRIGHT
            },
            crop: Crop {
                left: -1.0,
                ..Crop::default()
            },
            scale: Pair {
                x: 101.0,
                y: -101.0,
            },
            translation: Pair {
                x: MAX_TRANSLATION + 1.0,
                y: 0.0,
            },
            ..VideoGeometry::default()
        };
        let bad = g.out_of_range();
        assert_eq!(
            bad,
            [
                "translation.x",
                "scale.x",
                "scale.y",
                "crop.left",
                "opacity",
                "orientation",
                "layer"
            ]
        );
        assert_eq!(g.repair(), bad);
        assert!(g.is_valid());
        assert_eq!(g.opacity, 1.0);
        assert_eq!(g.layer, MAX_CUE_LAYER);
        assert_eq!(g.orientation, Orientation::UPRIGHT);
        assert_eq!(g.crop.left, 0.0);
        assert_eq!(
            g.scale,
            Pair {
                x: 100.0,
                y: -100.0
            }
        );
        assert_eq!(g.translation.x, MAX_TRANSLATION);
        // The ends of each range are inside it.
        let edge = VideoGeometry {
            opacity: 0.0,
            layer: 0,
            orientation: Orientation::about_axis(Axis::Y, -MAX_ROTATION),
            scale: Pair {
                x: -MAX_SCALE,
                y: 0.0,
            },
            crop: Crop {
                top: MAX_CROP,
                ..Crop::default()
            },
            ..VideoGeometry::default()
        };
        assert!(edge.is_valid());
    }

    #[test]
    fn a_fade_lists_only_its_ticked_values_and_a_relative_one_keeps_each_in_range() {
        let mut f = FadeGeometry::default();
        assert!(!f.any() && f.targets().is_empty());
        f.fade_scale = true;
        f.scale = Pair { x: 2.0, y: 3.0 };
        f.fade_rotation = true;
        f.rotation = -45.0;
        assert_eq!(
            f.targets(),
            vec![(PictureParam::ScaleX, 2.0), (PictureParam::ScaleY, 3.0),]
        );
        // The turn goes by itself: a single axis by its degrees, 3D to or by an orientation.
        f.rotation_type = RotationType::Y;
        assert_eq!(
            f.turn_target(false),
            Some(TurnTarget::About(Axis::Y, -45.0))
        );
        f.rotation_type = RotationType::Orientation;
        let o = Orientation::about_axis(Axis::X, 30.0);
        f.orientation = o;
        assert_eq!(f.turn_target(false), Some(TurnTarget::To(o)));
        assert_eq!(f.turn_target(true), Some(TurnTarget::By(o)));
        assert_eq!(PictureParam::Opacity.relative(0.5, 0.5), Some(0.25));
        assert_eq!(PictureParam::Opacity.relative(0.0, 0.5), None);
        assert_eq!(PictureParam::ScaleX.relative(60.0, 2.0), Some(MAX_SCALE));
        assert_eq!(PictureParam::TranslationY.relative(0.0, -10.0), Some(-10.0));
        assert_eq!(
            PictureParam::Rotation.relative(MAX_ROTATION - 10.0, 20.0),
            Some(MAX_ROTATION)
        );
        assert_eq!(PictureParam::Rotation.clamp(f64::NAN), 0.0);
        assert_eq!(PictureParam::Opacity.clamp(f64::INFINITY), 1.0);
        let mut bad = FadeGeometry {
            opacity: f64::NAN,
            scale: Pair { x: 1e9, y: 1.0 },
            ..FadeGeometry::default()
        };
        assert_eq!(bad.repair(), vec!["geometry.opacity", "geometry.scale.x"]);
        assert_eq!((bad.opacity, bad.scale.x), (1.0, MAX_SCALE));
        let mut again = bad;
        assert!(again.repair().is_empty(), "in range once repaired");
    }

    #[test]
    fn a_picture_ramp_reads_as_a_gain_ramp_and_holds_at_its_ends() {
        use crate::cue::FadeCurve;
        let r = PictureRamp {
            from: 100.0,
            to: -100.0,
            at: 1000,
            frames: 400,
            curve: FadeCurve::SCurve.into(),
            turn: None,
            path: None,
        };
        assert_eq!(r.value(0), 100.0);
        assert_eq!(r.value(1000), 100.0);
        assert_eq!(r.value(1200), 0.0);
        assert_eq!(r.value(1400), -100.0);
        assert_eq!(r.value(u64::MAX), -100.0);
        // At once: the new value from its own sample.
        let jump = PictureRamp {
            frames: 0,
            ..r.clone()
        };
        assert_eq!((jump.value(999), jump.value(1000)), (100.0, -100.0));
        assert!(r.ok(PictureParam::TranslationX));
        assert!(!r.ok(PictureParam::Opacity));
    }

    fn near3(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn turns_about_each_axis_follow_the_right_hand_rule_in_stage_space() {
        let right = [1.0, 0.0, 0.0];
        let up = [0.0, 1.0, 0.0];
        // Z: anticlockwise on the stage.
        assert!(near3(
            Orientation::about_axis(Axis::Z, 90.0).rotate(right),
            up
        ));
        // X: the top edge toward the audience.
        assert!(near3(
            Orientation::about_axis(Axis::X, 90.0).rotate(up),
            [0.0, 0.0, 1.0]
        ));
        // Y: the right edge away from the audience.
        assert!(near3(
            Orientation::about_axis(Axis::Y, 90.0).rotate(right),
            [0.0, 0.0, -1.0]
        ));
    }

    #[test]
    fn a_3d_turn_goes_the_shortest_way_never_past_180_degrees() {
        let from = Orientation::UPRIGHT;
        // 270 about Y is reached as 90 the other way.
        let to = Orientation::about_axis(Axis::Y, 270.0);
        let (turn, degrees) = TurnTarget::To(to).turn(from);
        assert!((degrees - 90.0).abs() < 1e-9, "{degrees}");
        assert!(near3(turn.axis, [0.0, -1.0, 0.0]));
        assert!(turn.at(degrees).near(to, 1e-9));
        // Halfway is the slerp's middle: 45 degrees about -Y.
        assert!(
            turn.at(degrees / 2.0)
                .near(Orientation::about_axis(Axis::Y, -45.0), 1e-9)
        );
        // From a turned picture: the turn ends exactly at the target, at most 180 degrees.
        let from =
            Orientation::about_axis(Axis::X, 40.0).then(Orientation::about_axis(Axis::Z, 75.0));
        let to = Orientation::about_axis(Axis::Y, 150.0);
        let (turn, degrees) = TurnTarget::To(to).turn(from);
        assert!((0.0..=180.0).contains(&degrees));
        assert!(turn.at(0.0).near(from, 1e-9));
        assert!(turn.at(degrees).near(to, 1e-9));
        // Already there: no turn.
        assert!(TurnTarget::To(to).turn(to).1.abs() < 1e-6);
    }

    #[test]
    fn a_single_axis_turn_goes_its_typed_degrees_past_180() {
        let (turn, degrees) = TurnTarget::About(Axis::X, 360.0).turn(Orientation::UPRIGHT);
        assert_eq!(degrees, 360.0);
        // A full turn: upside down halfway, upright at the end.
        assert!(
            turn.at(180.0)
                .near(Orientation::about_axis(Axis::X, 180.0), 1e-9)
        );
        assert!(turn.at(360.0).near(Orientation::UPRIGHT, 1e-9));
        let (turn, degrees) = TurnTarget::About(Axis::Z, -90.0).turn(Orientation::UPRIGHT);
        // Clockwise on the stage: the right edge goes down.
        assert!(near3(
            turn.at(degrees).rotate([1.0, 0.0, 0.0]),
            [0.0, -1.0, 0.0]
        ));
    }

    #[test]
    fn a_relative_turn_composes_after_the_pictures_own() {
        let step = Orientation::about_axis(Axis::Z, 30.0);
        let mut at = Orientation::UPRIGHT;
        for _ in 0..2 {
            let (turn, degrees) = TurnTarget::By(step).turn(at);
            assert!((degrees - 30.0).abs() < 1e-9);
            at = turn.at(degrees);
        }
        assert!(at.near(Orientation::about_axis(Axis::Z, 60.0), 1e-9));
        // Single axis, relative or not: that many degrees more.
        let (turn, degrees) = TurnTarget::About(Axis::Z, 30.0).turn(at);
        assert!(
            turn.at(degrees)
                .near(Orientation::about_axis(Axis::Z, 90.0), 1e-9)
        );
    }

    #[test]
    fn a_picture_turned_about_y_is_seen_in_perspective_and_mirrored_at_180() {
        let stage = (1000, 1000);
        let turned = |degrees| VideoGeometry {
            orientation: Orientation::about_axis(Axis::Y, degrees),
            ..custom()
        };
        // Right edge away: shorter than the left edge, which comes nearer.
        let q = quad(&turned(30.0), (200, 100), stage).unwrap();
        let left = q.corners[2][1] - q.corners[0][1];
        let right = q.corners[3][1] - q.corners[1][1];
        assert!(left > right, "{left} {right}");
        assert!(q.w[0] < 1.0 && q.w[1] > 1.0);
        // Edge on at 90: no width.
        let q = quad(&turned(90.0), (200, 100), stage).unwrap();
        assert!((q.corners[0][0] - q.corners[1][0]).abs() < 1e-9);
        // 180: mirrored, flat again.
        let q = quad(&turned(180.0), (200, 100), stage).unwrap();
        assert!(close(
            q.corners,
            [
                [600.0, 450.0],
                [400.0, 450.0],
                [600.0, 550.0],
                [400.0, 550.0]
            ]
        ));
        // Not turned: on the stage's plane.
        let q = quad(&custom(), (200, 100), stage).unwrap();
        assert_eq!(q.w, [1.0; 4]);
    }

    #[test]
    fn a_picture_turned_past_the_eye_is_not_drawn() {
        let g = VideoGeometry {
            orientation: Orientation::about_axis(Axis::X, 90.0),
            scale: Pair { x: 1.0, y: 100.0 },
            ..custom()
        };
        assert_eq!(quad(&g, (1000, 1000), (1000, 1000)), None);
    }

    #[test]
    fn a_file_written_with_a_rotation_reads_as_that_turn_about_z_and_saves_an_orientation() {
        let g: VideoGeometry =
            serde_json::from_str(r#"{"fill_stage":false,"rotation":90}"#).unwrap();
        assert!(
            g.orientation
                .near(Orientation::about_axis(Axis::Z, 90.0), 1e-12)
        );
        let text = serde_json::to_string(&g).unwrap();
        assert!(text.contains("\"orientation\"") && !text.contains("\"rotation\""));
        // An orientation is read back exactly as written, and wins over a rotation.
        let o =
            Orientation::about_axis(Axis::X, 33.3).then(Orientation::about_axis(Axis::Y, -71.0));
        let g = VideoGeometry {
            orientation: o,
            ..VideoGeometry::default()
        };
        let back: VideoGeometry =
            serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
        assert_eq!(back, g);
        let mut both = serde_json::to_value(g).unwrap();
        both["rotation"] = serde_json::json!(45.0);
        let back: VideoGeometry = serde_json::from_value(both).unwrap();
        assert_eq!(back.orientation, o);
    }

    #[test]
    fn an_orientation_not_of_length_one_is_refused_and_repaired() {
        let mut g = VideoGeometry {
            orientation: Orientation {
                w: 2.0,
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            ..VideoGeometry::default()
        };
        assert_eq!(g.out_of_range(), ["orientation"]);
        assert_eq!(g.repair(), ["orientation"]);
        assert_eq!(g.orientation, Orientation::UPRIGHT);
        let mut f = FadeGeometry {
            orientation: Orientation {
                w: 0.0,
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            ..FadeGeometry::default()
        };
        assert_eq!(f.repair(), ["geometry.orientation"]);
        assert!(f.orientation.is_valid());
    }
}
