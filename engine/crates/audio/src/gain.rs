// SPDX-License-Identifier: GPL-3.0-or-later

//! Gain helpers: dB conversion, fade curves and per-sample gain ramps.

use crate::fade_shape::FadeShape;

/// Levels at or below this are silence.
pub const SILENCE_DB: f64 = -120.0;

/// Safety ceiling for every gain the mixer applies (the show model itself stops at +12 dB).
pub const MAX_GAIN_DB: f64 = 24.0;

/// [`MAX_GAIN_DB`] as linear amplitude.
pub const MAX_GAIN: f32 = 15.848_932;

/// Makes a gain safe to apply: NaN is silence, everything else is clamped to ±[`MAX_GAIN`].
pub fn sanitize_gain(g: f32) -> f32 {
    if g.is_nan() {
        0.0
    } else {
        g.clamp(-MAX_GAIN, MAX_GAIN)
    }
}

/// Converts dB to linear amplitude. At or below [`SILENCE_DB`] (and NaN) is exactly 0.0.
pub fn db_to_linear(db: f64) -> f32 {
    if db.is_nan() || db <= SILENCE_DB {
        0.0
    } else {
        10f64.powf(db / 20.0) as f32
    }
}

/// Converts linear amplitude (sign ignored) to dB, clamped below at [`SILENCE_DB`].
pub fn linear_to_db(gain: f32) -> f64 {
    let g = f64::from(gain).abs();
    if g.is_nan() {
        return SILENCE_DB;
    }
    (20.0 * g.log10()).max(SILENCE_DB)
}

/// The exponential curve spans this many dB (a ratio of 1000), so it is close to dB-linear.
const EXP_K: f64 = 6.907_755_278_982_137; // ln(1000)

/// Fade curve shape. Each defines `f: [0, 1] → [0, 1]` with `f(0) = 0`, `f(1) = 1`, monotonic and
/// continuous; this is the shape of a rising ramp. A falling ramp traces the same gain path in
/// reverse (`1 − f(1 − t)`), so a fade-out is the time-reverse of the matching fade-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Curve {
    /// `f(t) = t`
    #[default]
    Linear,
    /// `f(t) = sin(πt/2)`: from/to silence the in and out curves are power-complementary.
    EqualPower,
    /// `f(t) = (1 − cos πt) / 2`
    SCurve,
    /// `f(t) = 1 − e(1 − t)`, the point reflection of [`Curve::Exponential`].
    Logarithmic,
    /// `f(t) = e(t) = (exp(kt) − 1) / (exp(k) − 1)`, `k = ln 1000`: about dB-linear over 60 dB.
    Exponential,
}

impl Curve {
    /// Rising shape `f(t)` for `t` in `[0, 1]` (clamped; NaN counts as 0).
    pub fn shape(self, t: f64) -> f64 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        // Same exact-ends guard as openlab-core's `curve_shape` (tests/level_maths.rs).
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        let v = match self {
            Curve::Linear => t,
            Curve::EqualPower => (t * std::f64::consts::FRAC_PI_2).sin(),
            Curve::SCurve => (1.0 - (t * std::f64::consts::PI).cos()) * 0.5,
            Curve::Logarithmic => 1.0 - exp_shape(1.0 - t),
            Curve::Exponential => exp_shape(t),
        };
        v.clamp(0.0, 1.0)
    }
}

fn exp_shape(t: f64) -> f64 {
    // Same guard as openlab-core's `exp_shape` (tests/level_maths.rs holds them bit-equal).
    if t >= 1.0 {
        return 1.0;
    }
    (EXP_K * t).exp_m1() / EXP_K.exp_m1()
}

/// A duration in frames plus the curve to follow. Zero frames means "immediately".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fade {
    pub frames: u64,
    pub curve: Curve,
}

impl Fade {
    pub const NONE: Fade = Fade {
        frames: 0,
        curve: Curve::Linear,
    };

    pub fn new(frames: u64, curve: Curve) -> Self {
        Fade { frames, curve }
    }
}

/// Gain at step `pos` of a ramp from `from` to `to` over `len` steps. Step 0 is exactly `from`,
/// step `len` (and beyond) exactly `to`.
pub fn ramp_value(from: f32, to: f32, pos: u64, len: u64, curve: Curve) -> f32 {
    if pos == 0 {
        return from;
    }
    if pos >= len {
        return to;
    }
    let t = pos as f64 / len as f64;
    let s = if to >= from {
        curve.shape(t)
    } else {
        1.0 - curve.shape(1.0 - t)
    };
    let (a, b) = (f64::from(from), f64::from(to));
    (a + (b - a) * s) as f32
}

/// The mixer's gain along a ramp or fade from `from` to `to` differs from [`ramp_value`] by at
/// most this times `max(|from|, |to|)`: −120 dB, the silence floor. One `f32` step of the
/// result is up to 1.2e-7 of it and the mixer's recurrence adds about 1e-13; a gain ramp's `f32`
/// sum and product add up to about 4.2e-7 more in the worst case. The first frame
/// and the end are exact.
pub const RAMP_TOLERANCE: f64 = 1e-6;

/// Ramp positions that are multiples of this are evaluated exactly; the frames between follow
/// a recurrence from the last one. Fixed and position-aligned, so a value depends only on the
/// ramp and its position, never on how the timeline is cut into blocks.
const KNOT: u64 = 64;

/// `1 / (exp(k) − 1)` of the exponential curve.
const EXP_INV: f64 = 1.0 / 999.0;

/// How [`CurveRamp`] gets the curve's progress `s` from its state `(x, y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// `y` is the position: `s = y · (1 / len)`, no division per frame.
    Linear,
    /// `(x, y) = (cos φ, sin φ)` with `φ = θ·pos`, advanced by a rotation through `θ`.
    /// Equal-power rising: `s = sin φ`.
    Sin,
    /// Equal-power falling: `s = 1 − cos φ`.
    OneMinusCos,
    /// S-curve, either way: `s = (1 − cos φ) / 2`.
    HalfOneMinusCos,
    /// `y = exp(k·t)`, advanced by multiplying with `exp(k/len)`: `s = (y − 1) / (e^k − 1)`
    /// (exponential rising, logarithmic falling).
    ExpUp,
    /// `y = exp(k·(1 − t))`, multiplied by `exp(−k/len)`: `s = 1 − (y − 1) / (e^k − 1)`
    /// (exponential falling, logarithmic rising).
    ExpDown,
}

/// The mixer's evaluator of [`ramp_value`]: one exact evaluation per [`KNOT`] frames of ramp
/// position instead of a `sin`/`cos`/`exp` per frame. A value is a pure function of the ramp
/// and the position, whatever order positions are asked in; consecutive positions cost a few
/// multiplications each. Position 0 is exactly `from` and `len` (and beyond) exactly `to`; every
/// other value is within [`RAMP_TOLERANCE`] of [`ramp_value`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct CurveRamp {
    from: f32,
    to: f32,
    len: u64,
    curve: Curve,
    kind: Kind,
    a: f64,
    d: f64,
    /// Rotation step `(cos θ, sin θ)`, or the multiplicative step in `cr`.
    cr: f64,
    sr: f64,
    /// Position the state `(x, y)` belongs to; `None` until the first evaluation.
    at: Option<u64>,
    x: f64,
    y: f64,
}

impl CurveRamp {
    pub(crate) fn new(from: f32, to: f32, len: u64, curve: Curve) -> Self {
        Self::with_direction(from, to, len, curve, to >= from)
    }

    /// The curve's progress `s` (0 to 1) along a ramp going the way `rising` says: what a gain
    /// ramp from `a` to `b` is `a + (b − a) · s` of, whatever `a` and `b` are.
    pub(crate) fn progress(len: u64, curve: Curve, rising: bool) -> Self {
        Self::with_direction(0.0, 1.0, len, curve, rising)
    }

    fn with_direction(from: f32, to: f32, len: u64, curve: Curve, rising: bool) -> Self {
        let kind = match (curve, rising) {
            (Curve::Linear, _) => Kind::Linear,
            (Curve::EqualPower, true) => Kind::Sin,
            (Curve::EqualPower, false) => Kind::OneMinusCos,
            (Curve::SCurve, _) => Kind::HalfOneMinusCos,
            (Curve::Exponential, true) | (Curve::Logarithmic, false) => Kind::ExpUp,
            (Curve::Exponential, false) | (Curve::Logarithmic, true) => Kind::ExpDown,
        };
        let n = len.max(1) as f64;
        let (cr, sr) = match kind {
            Kind::Linear => (1.0 / n, 0.0),
            Kind::Sin | Kind::OneMinusCos => {
                let (s, c) = (std::f64::consts::FRAC_PI_2 / n).sin_cos();
                (c, s)
            }
            Kind::HalfOneMinusCos => {
                let (s, c) = (std::f64::consts::PI / n).sin_cos();
                (c, s)
            }
            Kind::ExpUp => ((EXP_K / n).exp(), 0.0),
            Kind::ExpDown => ((-EXP_K / n).exp(), 0.0),
        };
        let (a, b) = (f64::from(from), f64::from(to));
        CurveRamp {
            from,
            to,
            len,
            curve,
            kind,
            a,
            d: b - a,
            cr,
            sr,
            at: None,
            x: 0.0,
            y: 0.0,
        }
    }

    /// Whether this evaluates the ramp `from → to` over `len` with `curve`.
    pub(crate) fn is(&self, from: f32, to: f32, len: u64, curve: Curve) -> bool {
        self.from.to_bits() == from.to_bits()
            && self.to.to_bits() == to.to_bits()
            && self.len == len
            && self.curve == curve
    }

    /// Value at `pos` of the ramp `from → to` over `len` with `curve`, first turning this into
    /// that ramp's evaluator if it is another's.
    pub(crate) fn value_of(&mut self, from: f32, to: f32, len: u64, curve: Curve, pos: u64) -> f32 {
        if !self.is(from, to, len, curve) {
            *self = CurveRamp::new(from, to, len, curve);
        }
        self.value(pos)
    }

    /// Value at `pos`; leaves the state ready for `pos + 1`.
    pub(crate) fn value(&mut self, pos: u64) -> f32 {
        if pos == 0 || pos >= self.len {
            return ramp_value(self.from, self.to, pos, self.len, self.curve);
        }
        if self.at != Some(pos) {
            self.seek(pos);
        }
        let v = self.output();
        let next = pos + 1;
        if next < self.len {
            if next.is_multiple_of(KNOT) {
                self.anchor(next);
            } else {
                self.step();
            }
            self.at = Some(next);
        }
        v
    }

    /// `f(slot, value)` for each slot of `out` and the values at positions `pos, pos + 1, …`:
    /// bit for bit what [`Self::value`] gives at each position, by the same operations, but with
    /// the curve's branches taken once per stretch between knots instead of once per frame.
    /// Leaves the state ready for the position after the last.
    #[inline]
    pub(crate) fn apply(&mut self, pos: u64, out: &mut [f32], mut f: impl FnMut(&mut f32, f32)) {
        let mut rest = out;
        let mut p = pos;
        if p == 0
            && let Some((o, tail)) = std::mem::take(&mut rest).split_first_mut()
        {
            f(o, self.from);
            rest = tail;
            p = 1;
        }
        let mid = usize::try_from(self.len.saturating_sub(p))
            .unwrap_or(usize::MAX)
            .min(rest.len());
        let (mut body, end) = rest.split_at_mut(mid);
        if !body.is_empty() && self.at != Some(p) {
            self.seek(p);
        }
        while !body.is_empty() {
            let k = usize::try_from(KNOT - p % KNOT)
                .unwrap_or(usize::MAX)
                .min(body.len());
            let (seg, more) = body.split_at_mut(k);
            self.run(seg, &mut f);
            body = more;
            p += k as u64;
            // As in `value`: the state moves to the next position only inside the ramp.
            if p < self.len {
                if p.is_multiple_of(KNOT) {
                    self.anchor(p);
                }
                self.at = Some(p);
            } else {
                self.at = None;
            }
        }
        for o in end {
            f(o, self.to);
        }
    }

    /// `f` of the outputs over `seg`, stepping after each; [`Self::output`] and [`Self::step`]
    /// written out per kind so the loop has no branch on it.
    #[inline]
    fn run(&mut self, seg: &mut [f32], f: &mut impl FnMut(&mut f32, f32)) {
        let (a, d) = (self.a, self.d);
        let out = |s: f64| (a + d * s.clamp(0.0, 1.0)) as f32;
        match self.kind {
            Kind::Linear => {
                let inv = self.cr;
                let mut y = self.y;
                for o in seg {
                    f(o, out(y * inv));
                    y += 1.0;
                }
                self.y = y;
            }
            Kind::Sin => self.rotate(seg, f, |_, y| out(y)),
            Kind::OneMinusCos => self.rotate(seg, f, |x, _| out(1.0 - x)),
            Kind::HalfOneMinusCos => self.rotate(seg, f, |x, _| out((1.0 - x) * 0.5)),
            Kind::ExpUp => self.scale(seg, f, |y| out((y - 1.0) * EXP_INV)),
            Kind::ExpDown => self.scale(seg, f, |y| out(1.0 - (y - 1.0) * EXP_INV)),
        }
    }

    #[inline]
    fn rotate(
        &mut self,
        seg: &mut [f32],
        f: &mut impl FnMut(&mut f32, f32),
        out: impl Fn(f64, f64) -> f32,
    ) {
        let (cr, sr) = (self.cr, self.sr);
        let (mut x, mut y) = (self.x, self.y);
        for o in seg {
            f(o, out(x, y));
            (x, y) = (x * cr - y * sr, y * cr + x * sr);
        }
        (self.x, self.y) = (x, y);
    }

    #[inline]
    fn scale(
        &mut self,
        seg: &mut [f32],
        f: &mut impl FnMut(&mut f32, f32),
        out: impl Fn(f64) -> f32,
    ) {
        let cr = self.cr;
        let mut y = self.y;
        for o in seg {
            f(o, out(y));
            y *= cr;
        }
        self.y = y;
    }

    /// [`Self::apply`] for the ramp `from → to` over `len` with `curve`, first turning this into
    /// that ramp's evaluator if it is another's (as [`Self::value_of`]).
    #[inline]
    pub(crate) fn apply_of(
        &mut self,
        ramp: (f32, f32, u64, Curve),
        pos: u64,
        out: &mut [f32],
        f: impl FnMut(&mut f32, f32),
    ) {
        let (from, to, len, curve) = ramp;
        if !self.is(from, to, len, curve) {
            *self = CurveRamp::new(from, to, len, curve);
        }
        self.apply(pos, out, f);
    }

    /// Value at `pos` without moving the state.
    pub(crate) fn peek(&self, pos: u64) -> f32 {
        let mut c = *self;
        c.value(pos)
    }

    /// The state at `pos`: exact at the knot at or before it, then stepped. [`Self::value`]
    /// reaches every position by the same operations, so both agree to the bit.
    fn seek(&mut self, pos: u64) {
        let knot = pos - pos % KNOT;
        self.anchor(knot);
        for _ in knot..pos {
            self.step();
        }
        self.at = Some(pos);
    }

    fn anchor(&mut self, pos: u64) {
        let t = pos as f64 / self.len as f64;
        match self.kind {
            Kind::Linear => self.y = pos as f64,
            Kind::Sin | Kind::OneMinusCos => {
                (self.y, self.x) = (t * std::f64::consts::FRAC_PI_2).sin_cos();
            }
            Kind::HalfOneMinusCos => (self.y, self.x) = (t * std::f64::consts::PI).sin_cos(),
            Kind::ExpUp => self.y = (EXP_K * t).exp(),
            Kind::ExpDown => self.y = (EXP_K * (1.0 - t)).exp(),
        }
    }

    fn step(&mut self) {
        match self.kind {
            Kind::Linear => self.y += 1.0,
            Kind::Sin | Kind::OneMinusCos | Kind::HalfOneMinusCos => {
                let (x, y) = (self.x, self.y);
                self.x = x * self.cr - y * self.sr;
                self.y = y * self.cr + x * self.sr;
            }
            Kind::ExpUp | Kind::ExpDown => self.y *= self.cr,
        }
    }

    fn output(&self) -> f32 {
        let s = match self.kind {
            Kind::Linear => self.y * self.cr,
            Kind::Sin => self.y,
            Kind::OneMinusCos => 1.0 - self.x,
            Kind::HalfOneMinusCos => (1.0 - self.x) * 0.5,
            Kind::ExpUp => (self.y - 1.0) * EXP_INV,
            Kind::ExpDown => 1.0 - (self.y - 1.0) * EXP_INV,
        };
        (self.a + self.d * s.clamp(0.0, 1.0)) as f32
    }
}

/// Stretches of curve progress a mixer keeps at once, in sets of [`SHAPE_WAYS`], so a gain finds
/// its stretch whatever order the render walks the gains in. Shapes past these only cost
/// recomputing.
const SHAPE_SLOTS: usize = 128;
const SHAPE_WAYS: usize = 8;
const SHAPE_SETS: usize = SHAPE_SLOTS / SHAPE_WAYS;

/// One stretch of a curve's progress: what a gain ramp needs besides its own ends.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ShapeKey {
    len: u64,
    curve: Curve,
    rising: bool,
    pos: u64,
    frames: usize,
}

impl ShapeKey {
    /// The first slot of the set this key belongs in.
    fn set(&self) -> usize {
        const MIX: u64 = 0x9E37_79B9_7F4A_7C15;
        let shape = (self.curve as u64) << 1 | u64::from(self.rising);
        let bits = (self.len ^ shape.wrapping_mul(MIX))
            .wrapping_mul(MIX)
            .rotate_left(23)
            ^ self.pos;
        let top = bits.wrapping_mul(MIX) >> (u64::BITS - SHAPE_SETS.trailing_zeros());
        top as usize * SHAPE_WAYS
    }
}

/// The curve progress of the ramps being rendered, each stretch worked out once however many
/// gains follow it: a whole-matrix edit or Fade is thousands of ramps of one shape, and a gain
/// is then one multiply and one add per frame ([`Param::fill`]). A stretch is a pure function of
/// its key, so a hit is right whenever it was computed. Preallocated; never allocates.
#[derive(Debug)]
pub(crate) struct Shapes {
    frames: usize,
    keys: Vec<Option<ShapeKey>>,
    /// `SHAPE_SLOTS` stretches of `frames` each.
    values: Vec<f32>,
    /// The way of each set to replace next.
    next: [u8; SHAPE_SETS],
}

impl Shapes {
    /// Room for stretches of up to `frames` (the mixer's block).
    pub(crate) fn new(frames: usize) -> Self {
        let frames = frames.max(1);
        Shapes {
            frames,
            keys: vec![None; SHAPE_SLOTS],
            values: vec![0.0; SHAPE_SLOTS * frames],
            next: [0; SHAPE_SETS],
        }
    }

    /// The progress at positions `key.pos..key.pos + key.frames`; `key.frames` is at most
    /// [`Self::new`]'s. Empty if it were more.
    fn get(&mut self, key: ShapeKey) -> &[f32] {
        let set = key.set();
        let ways = self.keys.get(set..set + SHAPE_WAYS).unwrap_or(&[]);
        let slot = match ways.iter().position(|k| *k == Some(key)) {
            Some(way) => set + way,
            None => self.compute(key, set),
        };
        let start = slot * self.frames;
        self.values.get(start..start + key.frames).unwrap_or(&[])
    }

    /// Computes `key` into the next way of its set. Returns the slot.
    fn compute(&mut self, key: ShapeKey, set: usize) -> usize {
        let Some(next) = self.next.get_mut(set / SHAPE_WAYS) else {
            return set;
        };
        let slot = set + usize::from(*next);
        *next = (*next + 1) % SHAPE_WAYS as u8;
        let start = slot * self.frames;
        if let (Some(k), Some(out)) = (
            self.keys.get_mut(slot),
            self.values.get_mut(start..start + key.frames),
        ) {
            // Unset while it is written: a fault here must not leave half a stretch to be found.
            *k = None;
            CurveRamp::progress(key.len, key.curve, key.rising).apply(key.pos, out, |o, v| *o = v);
            *k = Some(key);
        }
        slot
    }

    /// As good as new, for a test to compare against nothing shared.
    #[cfg(test)]
    fn forget(&mut self) {
        self.keys.fill(None);
    }
}

/// A gain ramp: `from + delta · s` for the curve's progress `s`. The evaluator is shared
/// ([`Shapes`]), so a ramp is small and thousands of them stay cheap to walk. A ramp on a Fade
/// cue's curve names the voice's own [`FadeShape`] it follows instead (`shape`).
#[derive(Clone, Copy, Debug)]
struct Ramp {
    pos: u64,
    len: u64,
    from: f32,
    delta: f32,
    to: f32,
    curve: Curve,
    shape: Option<u8>,
}

impl Ramp {
    /// The direction of the curve: a falling ramp is the time-reverse of a rising one.
    fn rising(&self) -> bool {
        self.delta >= 0.0
    }
}

/// A gain that can ramp, advanced one sample at a time on the audio thread.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Param {
    value: f32,
    ramp: Option<Ramp>,
}

impl Param {
    pub(crate) fn new(value: f32) -> Self {
        Param { value, ramp: None }
    }

    /// Value at the next sample to be rendered.
    pub(crate) fn current(&self) -> f32 {
        if let Some(v) = self.on_shape(&[]) {
            return v;
        }
        match &self.ramp {
            // What `fill` writes for this position, to the bit.
            Some(r) => {
                let s = CurveRamp::progress(r.len, r.curve, r.rising()).peek(r.pos);
                r.from + r.delta * s
            }
            None => self.value,
        }
    }

    /// [`Self::current_own`] of a gain that follows no Fade cue curve.
    #[cfg(test)]
    pub(crate) fn current_in(&self, shapes: &mut Shapes) -> f32 {
        self.current_own(shapes, &[])
    }

    /// [`Self::current`] through `shapes`: the curve is worked out once for all the gains asked
    /// about a position, so asking thousands of them (a whole-matrix edit during a Fade, a pause
    /// tail) costs what they multiply, not one evaluator each. A voice's gain may follow one of
    /// the voice's own Fade cue curves (`own`).
    pub(crate) fn current_own(&self, shapes: &mut Shapes, own: &[Option<FadeShape>]) -> f32 {
        if let Some(v) = self.on_shape(own) {
            return v;
        }
        match &self.ramp {
            Some(r) => {
                let s = shapes.get(ShapeKey {
                    len: r.len,
                    curve: r.curve,
                    rising: r.rising(),
                    pos: r.pos,
                    frames: 1,
                });
                s.first().map_or(self.value, |s| r.from + r.delta * s)
            }
            None => self.value,
        }
    }

    /// The value now of a ramp on one of `own`'s shapes. `None` for any other ramp, and for one
    /// whose shape `own` does not hold (it then moves linearly).
    fn on_shape(&self, own: &[Option<FadeShape>]) -> Option<f32> {
        let r = self.ramp.as_ref()?;
        let shape = own.get(usize::from(r.shape?))?.as_ref()?;
        Some(shape.value(r.from, r.to, r.pos, r.len))
    }

    /// The shape slot of `own` this gain's ramp follows, if any.
    pub(crate) fn shape(&self) -> Option<u8> {
        self.ramp.as_ref().and_then(|r| r.shape)
    }

    /// Constant zero: contributes nothing and needs no per-sample work.
    pub(crate) fn is_silent(&self) -> bool {
        self.ramp.is_none() && self.value == 0.0
    }

    /// The value while not ramping: every sample of the next block has it.
    pub(crate) fn steady(&self) -> Option<f32> {
        match self.ramp {
            Some(_) => None,
            None => Some(self.value),
        }
    }

    pub(crate) fn is_ramping(&self) -> bool {
        self.ramp.is_some()
    }

    /// The samples its ramp still takes.
    pub(crate) fn left(&self) -> u64 {
        self.ramp.map_or(0, |r| r.len.saturating_sub(r.pos))
    }

    pub(crate) fn set(&mut self, value: f32) {
        self.value = value;
        self.ramp = None;
    }

    /// Ends a ramp at once on its target (nothing has been heard through it yet).
    pub(crate) fn finish(&mut self) {
        if let Some(r) = self.ramp.take() {
            self.value = r.to;
        }
    }

    /// Ramps from the current value to `to`, starting at the next sample.
    pub(crate) fn ramp_to(&mut self, to: f32, frames: u64, curve: Curve) {
        self.ramp_from(self.current(), to, frames, curve);
    }

    /// [`Self::ramp_to`], for one of many gains moving together ([`Self::current_own`]).
    #[cfg(test)]
    pub(crate) fn ramp_to_in(&mut self, to: f32, frames: u64, curve: Curve, shapes: &mut Shapes) {
        self.ramp_from(self.current_in(shapes), to, frames, curve);
    }

    fn ramp_from(&mut self, from: f32, to: f32, frames: u64, curve: Curve) {
        self.ramp_shaped(from, to, frames, curve, None);
    }

    /// Ramps from `from` to `to` over `frames` on `curve`, or on the voice's own shape `shape`
    /// (then `curve` is what it falls back to if the shape is missing).
    pub(crate) fn ramp_shaped(
        &mut self,
        from: f32,
        to: f32,
        frames: u64,
        curve: Curve,
        shape: Option<u8>,
    ) {
        if frames == 0 {
            self.set(to);
        } else {
            self.ramp = Some(Ramp {
                pos: 0,
                len: frames,
                from,
                delta: to - from,
                to,
                curve,
                shape,
            });
        }
    }

    /// Writes the next `out.len()` values. The first of a ramp is exactly where it started, and
    /// the ramp ends exactly on its target; between, within [`RAMP_TOLERANCE`] of [`ramp_value`].
    pub(crate) fn fill(&mut self, out: &mut [f32], shapes: &mut Shapes) {
        self.fill_own(out, shapes, &[]);
    }

    /// [`Self::fill`] of a voice's gain, which may follow one of the voice's own Fade cue curves
    /// (`own`): exactly [`FadeShape::value`] at each position.
    pub(crate) fn fill_own(
        &mut self,
        out: &mut [f32],
        shapes: &mut Shapes,
        own: &[Option<FadeShape>],
    ) {
        let mut rest = out;
        if let Some(r) = &mut self.ramp {
            let n = usize::try_from(r.len - r.pos)
                .unwrap_or(usize::MAX)
                .min(rest.len());
            let (head, tail) = rest.split_at_mut(n);
            let rising = r.rising();
            let shape = r
                .shape
                .and_then(|i| own.get(usize::from(i)))
                .and_then(Option::as_ref);
            if let Some(shape) = shape {
                shape.fill(r.from, r.to, r.pos, r.len, head);
                r.pos += head.len() as u64;
            }
            let head = if shape.is_some() { &mut [][..] } else { head };
            for stretch in head.chunks_mut(shapes.frames) {
                let s = shapes.get(ShapeKey {
                    len: r.len,
                    curve: r.curve,
                    rising,
                    pos: r.pos,
                    frames: stretch.len(),
                });
                for (o, s) in stretch.iter_mut().zip(s) {
                    *o = r.from + r.delta * s;
                }
                r.pos += stretch.len() as u64;
            }
            if r.pos >= r.len {
                self.value = r.to;
                self.ramp = None;
            }
            rest = tail;
        }
        rest.fill(self.value);
    }

    /// Skips `n` samples without producing values.
    pub(crate) fn advance(&mut self, n: usize) {
        if let Some(r) = &mut self.ramp {
            r.pos = r.pos.saturating_add(n as u64);
            if r.pos >= r.len {
                self.value = r.to;
                self.ramp = None;
            }
        }
    }
}

/// The lowest gain a [`DbParam`] ramp works with: -120 dB. A ramp from or to silence (0.0) runs
/// from or to it, and a ramp to silence ends on exactly 0.0.
const DB_FLOOR: f64 = 1e-6;

/// A gain that ramps evenly in dB: on sample `k` of an `n`-sample ramp from `a` to `b` it is
/// `a * (b / a)^(k / n)` (ends below [`DB_FLOOR`] taken at it), so a duck of -12 dB is at -3, -6
/// and -9 dB a quarter, half and three quarters of the way, both ways. Sample `k = 0` is exactly
/// `a` and the ramp ends exactly on `b`. A new ramp starts from the value the old one would have
/// had on its first sample. Each sample is one multiply (the per-sample ratio is worked out once
/// when the ramp starts, in `f64`, so a long ramp does not drift audibly); no allocation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct DbParam {
    value: f32,
    ramp: Option<DbRamp>,
}

#[derive(Clone, Copy, Debug)]
struct DbRamp {
    /// The value of the next sample.
    next: f64,
    /// What each sample is multiplied by.
    step: f64,
    /// Samples left before `to`.
    left: u64,
    to: f32,
}

impl DbParam {
    pub(crate) fn new(value: f32) -> Self {
        Self { value, ramp: None }
    }

    /// Value at the next sample to be rendered.
    pub(crate) fn current(&self) -> f32 {
        match &self.ramp {
            Some(r) => r.next as f32,
            None => self.value,
        }
    }

    pub(crate) fn is_ramping(&self) -> bool {
        self.ramp.is_some()
    }

    pub(crate) fn set(&mut self, value: f32) {
        self.value = value;
        self.ramp = None;
    }

    /// Ramps from the current value to `to` over `frames` samples, evenly in dB.
    pub(crate) fn ramp_to(&mut self, to: f32, frames: u64) {
        let from = f64::from(self.current()).max(DB_FLOOR);
        let end = f64::from(to).max(DB_FLOOR);
        if frames == 0 || !from.is_finite() || !end.is_finite() {
            return self.set(to);
        }
        let step = ((end / from).ln() / frames as f64).exp();
        self.ramp = Some(DbRamp {
            next: from,
            step,
            left: frames,
            to,
        });
    }

    /// Writes the next `out.len()` values.
    pub(crate) fn fill(&mut self, out: &mut [f32]) {
        let mut rest = out;
        if let Some(r) = &mut self.ramp {
            let n = usize::try_from(r.left)
                .unwrap_or(usize::MAX)
                .min(rest.len());
            let (head, tail) = rest.split_at_mut(n);
            for o in head.iter_mut() {
                *o = r.next as f32;
                r.next *= r.step;
            }
            r.left -= n as u64;
            if r.left == 0 {
                self.value = r.to;
                self.ramp = None;
            }
            rest = tail;
        }
        rest.fill(self.value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_db_ramp_is_even_in_db_starts_where_it_was_and_ends_on_its_target() {
        let mut p = DbParam::new(1.0);
        let g = db_to_linear(-12.0);
        p.ramp_to(g, 1000);
        let mut out = vec![0.0f32; 1200];
        p.fill(&mut out);
        assert_eq!(out[0], 1.0);
        for (k, db) in [(250, -3.0), (500, -6.0), (750, -9.0)] {
            assert!((linear_to_db(out[k]) - db).abs() < 1e-3, "{k}: {}", out[k]);
        }
        assert_eq!(out[1000], g);
        assert!(!p.is_ramping());
        // To silence: on down to -120 dB, then exactly 0.0; and back up from it.
        p.ramp_to(0.0, 100);
        p.fill(&mut out[..100]);
        assert_eq!(p.current(), 0.0);
        p.ramp_to(1.0, 100);
        p.fill(&mut out[..101]);
        assert!((out[0] - 1e-6).abs() < 1e-9);
        assert_eq!(out[100], 1.0);
        // A retarget goes on from where it was.
        p.ramp_to(0.25, 100);
        p.fill(&mut out[..50]);
        let here = p.current();
        p.ramp_to(1.0, 100);
        p.fill(&mut out[..1]);
        assert_eq!(out[0], here);
    }

    const ALL: [Curve; 5] = [
        Curve::Linear,
        Curve::EqualPower,
        Curve::SCurve,
        Curve::Logarithmic,
        Curve::Exponential,
    ];

    #[test]
    fn db_conversion() {
        assert_eq!(db_to_linear(0.0), 1.0);
        assert_eq!(db_to_linear(-120.0), 0.0);
        assert_eq!(db_to_linear(-200.0), 0.0);
        assert_eq!(db_to_linear(f64::NAN), 0.0);
        assert!((db_to_linear(-6.0) - 0.501_187).abs() < 1e-6);
        assert!((db_to_linear(-119.9) - 1.0116e-6).abs() < 1e-9);
        assert_eq!(linear_to_db(0.0), SILENCE_DB);
        assert_eq!(linear_to_db(1.0), 0.0);
        assert!((linear_to_db(0.5) + 6.0206).abs() < 1e-4);
        for db in [-100.0, -40.0, -3.0, 0.0, 6.0] {
            assert!((linear_to_db(db_to_linear(db)) - db).abs() < 1e-4, "{db}");
        }
    }

    #[test]
    fn gain_ceiling_and_sanitize() {
        assert!((db_to_linear(MAX_GAIN_DB) - MAX_GAIN).abs() < 1e-5);
        assert_eq!(sanitize_gain(f32::NAN), 0.0);
        assert_eq!(sanitize_gain(1e10), MAX_GAIN);
        assert_eq!(sanitize_gain(f32::INFINITY), MAX_GAIN);
        assert_eq!(sanitize_gain(-1e10), -MAX_GAIN);
        assert_eq!(sanitize_gain(0.5), 0.5);
        assert_eq!(sanitize_gain(0.0), 0.0);
    }

    #[test]
    fn curve_shape_of_nan_is_zero() {
        for c in ALL {
            assert_eq!(c.shape(f64::NAN), 0.0, "{c:?}");
        }
    }

    #[test]
    fn curve_endpoints_exact_and_monotonic() {
        for c in ALL {
            assert_eq!(c.shape(0.0), 0.0, "{c:?}");
            assert_eq!(c.shape(1.0), 1.0, "{c:?}");
            let mut prev = 0.0;
            for i in 0..=100_000 {
                let v = c.shape(f64::from(i) / 100_000.0);
                assert!(v >= prev, "{c:?} not monotonic at {i}");
                prev = v;
            }
            // Continuity: no jump larger than the steepest slope (k·e^k/(e^k−1) ≈ 6.9) allows.
            for i in 0..1000 {
                let (a, b) = (
                    c.shape(f64::from(i) / 1000.0),
                    c.shape(f64::from(i + 1) / 1000.0),
                );
                assert!(b - a < 0.0075, "{c:?} jumps at {i}");
            }
        }
    }

    #[test]
    fn curve_midpoints_match_formulas() {
        let mid = |c: Curve| c.shape(0.5);
        assert_eq!(mid(Curve::Linear), 0.5);
        assert!((mid(Curve::EqualPower) - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        assert!((mid(Curve::SCurve) - 0.5).abs() < 1e-12);
        let e = (1000f64.sqrt() - 1.0) / 999.0;
        assert!((mid(Curve::Exponential) - e).abs() < 1e-12);
        assert!((mid(Curve::Logarithmic) - (1.0 - e)).abs() < 1e-12);
    }

    #[test]
    fn falling_ramp_is_time_reverse_of_rising() {
        for c in ALL {
            for pos in 0..=100 {
                let up = ramp_value(0.0, 1.0, 100 - pos, 100, c);
                let down = ramp_value(1.0, 0.0, pos, 100, c);
                assert!((up - down).abs() < 1e-6, "{c:?} {pos}");
            }
            assert_eq!(ramp_value(1.0, 0.0, 100, 100, c), 0.0);
            assert_eq!(ramp_value(0.0, 1.0, 0, 100, c), 0.0);
        }
        // Equal power: in² + out² = 1 throughout a crossfade.
        for pos in 0..=64 {
            let i = ramp_value(0.0, 1.0, pos, 64, Curve::EqualPower);
            let o = ramp_value(1.0, 0.0, pos, 64, Curve::EqualPower);
            assert!((i * i + o * o - 1.0).abs() < 1e-6);
        }
    }

    #[test]
    fn param_fill_matches_ramp_value_and_lands_on_target() {
        let mut p = Param::new(1.0);
        p.ramp_to(0.0, 10, Curve::SCurve);
        let mut buf = [9.0; 16];
        let mut shapes = Shapes::new(16);
        p.fill(&mut buf[..4], &mut shapes);
        p.advance(2);
        p.fill(&mut buf[4..], &mut shapes);
        assert_eq!(buf[0], 1.0, "a ramp starts exactly where it was");
        for (i, v) in buf[..4].iter().enumerate() {
            within_bound(1.0, 0.0, 10, Curve::SCurve, i as u64, *v);
        }
        within_bound(1.0, 0.0, 10, Curve::SCurve, 6, buf[4]);
        assert!(buf[8..].iter().all(|v| *v == 0.0));
        assert!(p.is_silent());
    }

    #[test]
    fn ramp_from_mid_ramp_starts_at_current_value() {
        let mut p = Param::new(0.0);
        p.ramp_to(1.0, 100, Curve::Linear);
        p.advance(50);
        p.ramp_to(0.0, 10, Curve::Linear);
        let mut buf = [0.0; 1];
        p.fill(&mut buf, &mut Shapes::new(1));
        assert_eq!(buf[0], 0.5);
    }

    /// Four hours at 192 kHz: the longest ramp the tests stand in for.
    const HOURS: u64 = 4 * 3600 * 192_000;

    fn within_bound(from: f32, to: f32, len: u64, curve: Curve, pos: u64, got: f32) -> f64 {
        let want = ramp_value(from, to, pos, len, curve);
        let err = (f64::from(got) - f64::from(want)).abs();
        let scale = f64::from(from.abs().max(to.abs()));
        assert!(
            err <= RAMP_TOLERANCE * scale,
            "{curve:?} {from}->{to} len {len} pos {pos}: {got} vs {want} (err {err:e})"
        );
        if scale > 0.0 { err / scale } else { 0.0 }
    }

    fn gain() -> impl proptest::strategy::Strategy<Value = f32> {
        use proptest::prelude::*;
        prop_oneof![
            Just(0.0f32),
            Just(1.0f32),
            Just(MAX_GAIN),
            -MAX_GAIN..MAX_GAIN,
            0.0f32..1e-3,
        ]
    }

    fn length() -> impl proptest::strategy::Strategy<Value = u64> {
        use proptest::prelude::*;
        prop_oneof![1u64..=200, 1u64..=100_000, 1u64..=HOURS]
    }

    proptest::proptest! {
        /// Any position, however it is reached, is within the bound; the ends are exact.
        #[test]
        fn curve_ramp_is_within_bound_of_ramp_value(
            c in 0usize..5,
            from in gain(),
            to in gain(),
            len in length(),
            frac in 0.0f64..=1.0,
        ) {
            let curve = ALL[c];
            let r = CurveRamp::new(from, to, len, curve);
            let pos = ((len as f64 * frac) as u64).min(len);
            within_bound(from, to, len, curve, pos, r.peek(pos));
            // The worst drift is on the last frame before a knot.
            let late = (pos - pos % KNOT + KNOT - 1).min(len);
            within_bound(from, to, len, curve, late, r.peek(late));
            proptest::prop_assert_eq!(r.peek(0).to_bits(), from.to_bits());
            proptest::prop_assert_eq!(r.peek(len).to_bits(), to.to_bits());
            proptest::prop_assert_eq!(r.peek(len + 1).to_bits(), to.to_bits());
        }

        /// Values are a pure function of the position: rendering in any blocks, with skips,
        /// gives the bits a fresh evaluator gives for that position.
        #[test]
        fn curve_ramp_does_not_depend_on_how_positions_are_reached(
            c in 0usize..5,
            from in gain(),
            to in gain(),
            len in length(),
            frac in 0.0f64..1.0,
            cuts in proptest::collection::vec((1u64..300, 0u64..200), 1..12),
        ) {
            let curve = ALL[c];
            let mut r = CurveRamp::new(from, to, len, curve);
            let mut pos = (len as f64 * frac) as u64;
            for (run, skip) in cuts {
                for p in pos..pos + run {
                    let fresh = CurveRamp::new(from, to, len, curve).peek(p);
                    proptest::prop_assert_eq!(r.value(p).to_bits(), fresh.to_bits(), "pos {}", p);
                }
                pos += run + skip;
            }
        }

        /// The block evaluator gives the bits `value` gives at every position, from any start,
        /// over any span (across knots, the end and beyond), and leaves a state that agrees.
        #[test]
        fn curve_ramp_apply_matches_value_bit_for_bit(
            c in 0usize..5,
            from in gain(),
            to in gain(),
            len in proptest::prop_oneof![1u64..=200, 1u64..=100_000],
            frac in 0.0f64..=1.2,
            spans in proptest::collection::vec((0usize..300, 0u64..100), 1..8),
        ) {
            use proptest::prelude::*;
            let curve = ALL[c];
            let mut r = CurveRamp::new(from, to, len, curve);
            let mut pos = (len as f64 * frac) as u64;
            let mut buf = [0.0f32; 300];
            for (n, skip) in spans {
                let out = &mut buf[..n];
                r.apply(pos, out, |o, v| *o = v);
                for (k, v) in out.iter().enumerate() {
                    let want = CurveRamp::new(from, to, len, curve).peek(pos + k as u64);
                    prop_assert_eq!(v.to_bits(), want.to_bits(), "pos {}", pos + k as u64);
                }
                pos += n as u64;
                let want = CurveRamp::new(from, to, len, curve).peek(pos);
                prop_assert_eq!(r.value(pos).to_bits(), want.to_bits());
                pos += 1 + skip;
            }
        }

        /// `Param` cut into any blocks, with skipped stretches, follows the same values.
        #[test]
        fn param_fill_is_block_split_independent(
            c in 0usize..5,
            from in gain(),
            to in gain(),
            len in 1u64..5000,
            cuts in proptest::collection::vec((0usize..700, proptest::bool::ANY), 1..20),
        ) {
            let curve = ALL[c];
            // One whole render is the reference; the stretches are smaller than some spans.
            let mut whole = Param::new(from);
            whole.ramp_to(to, len, curve);
            let mut want = vec![0.0f32; len as usize + 700 * 20];
            whole.fill(&mut want, &mut Shapes::new(64));
            let mut p = Param::new(from);
            p.ramp_to(to, len, curve);
            let mut shapes = Shapes::new(64);
            let mut pos = 0usize;
            let mut buf = [0.0f32; 700];
            for (n, skip) in cuts {
                if skip {
                    p.advance(n);
                } else {
                    let out = &mut buf[..n];
                    p.fill(out, &mut shapes);
                    for (k, v) in out.iter().enumerate() {
                        proptest::prop_assert_eq!(v.to_bits(), want[pos + k].to_bits());
                    }
                }
                pos += n;
                proptest::prop_assert_eq!(p.current().to_bits(), want[pos].to_bits());
            }
        }

        /// A gain ramp follows `ramp_value` within the bound on every curve and any ends, from its
        /// exact first value to its exact target.
        #[test]
        fn param_ramps_are_within_bound_and_end_exactly(
            c in 0usize..5,
            from in gain(),
            to in gain(),
            len in proptest::prop_oneof![1u64..=200, 1u64..=20_000],
        ) {
            let curve = ALL[c];
            let mut p = Param::new(from);
            p.ramp_to(to, len, curve);
            let mut out = vec![0.0f32; len as usize + 3];
            p.fill(&mut out, &mut Shapes::new(512));
            proptest::prop_assert_eq!(out[0].to_bits(), from.to_bits());
            for (pos, v) in out.iter().enumerate().take(len as usize) {
                within_bound(from, to, len, curve, pos as u64, *v);
            }
            proptest::prop_assert!(out[len as usize..].iter().all(|v| v.to_bits() == to.to_bits()));
            proptest::prop_assert!(p.steady().is_some());
        }

        /// Both ways of asking a ramp's value give what the next `fill` writes, to the bit, and a
        /// new ramp from either starts there.
        #[test]
        fn current_in_shapes_is_what_fill_writes_next(
            c in 0usize..5,
            from in gain(),
            to in gain(),
            len in 1u64..5000,
            at in 0usize..6000,
            next in gain(),
        ) {
            let mut shapes = Shapes::new(64);
            let mut p = Param::new(from);
            p.ramp_to(to, len, ALL[c]);
            p.advance(at);
            let mut retargeted = p;
            let mut out = [0.0f32];
            let (current, shared) = (p.current(), p.current_in(&mut shapes));
            p.fill(&mut out, &mut shapes);
            proptest::prop_assert_eq!(current.to_bits(), out[0].to_bits());
            proptest::prop_assert_eq!(shared.to_bits(), out[0].to_bits());
            retargeted.ramp_to_in(next, 10, Curve::Linear, &mut shapes);
            retargeted.fill(&mut out, &mut shapes);
            proptest::prop_assert_eq!(current.to_bits(), out[0].to_bits());
        }
    }

    /// Every frame of long ramps, rendered in sequence: the drift never builds up past a knot.
    #[test]
    fn curve_ramp_streamed_over_a_long_ramp_stays_within_bound() {
        let len = 1 << 20;
        for c in ALL {
            for (from, to) in [(0.0, 1.0), (1.0, 0.0), (MAX_GAIN, 0.001), (0.25, 4.0)] {
                let mut r = CurveRamp::new(from, to, len, c);
                let mut worst: f64 = 0.0;
                for pos in 0..=len {
                    worst = worst.max(within_bound(from, to, len, c, pos, r.value(pos)));
                }
                assert!(worst <= 2.5e-7, "{c:?} {from}->{to}: worst {worst:e}");
                assert_eq!(r.value(len), to);
            }
        }
    }

    /// The last frame before every knot of a four-hour ramp, where the recurrence has run
    /// longest, and the frames around the ends.
    #[test]
    fn curve_ramp_worst_case_drift_over_hours() {
        for c in ALL {
            for (from, to) in [(0.0, 1.0), (1.0, 0.0), (MAX_GAIN, 0.0)] {
                let r = CurveRamp::new(from, to, HOURS, c);
                let mut worst: f64 = 0.0;
                let knots = HOURS / KNOT;
                for i in (0..knots).step_by((knots / 4000) as usize) {
                    let pos = i * KNOT + KNOT - 1;
                    worst = worst.max(within_bound(from, to, HOURS, c, pos, r.peek(pos)));
                }
                for pos in (1..200).chain(HOURS - 200..=HOURS) {
                    worst = worst.max(within_bound(from, to, HOURS, c, pos, r.peek(pos)));
                }
                assert!(worst <= 2.5e-7, "{c:?} {from}->{to}: worst {worst:e}");
                assert_eq!(r.peek(HOURS), to);
            }
        }
    }

    #[test]
    fn curve_ramp_of_a_new_ramp_restarts() {
        let mut r = CurveRamp::new(1.0, 0.0, 1000, Curve::SCurve);
        r.value(10);
        let v = r.value_of(0.5, 0.0, 300, Curve::EqualPower, 10);
        assert_eq!(
            v.to_bits(),
            CurveRamp::new(0.5, 0.0, 300, Curve::EqualPower)
                .peek(10)
                .to_bits()
        );
        assert!(r.is(0.5, 0.0, 300, Curve::EqualPower));
    }

    /// The largest error of a whole ramp on every curve, either way, near the worst case for the
    /// `f32` sum: full scale across the sign, over a long ramp.
    #[test]
    fn a_gain_ramp_at_full_scale_stays_within_half_the_bound() {
        for c in ALL {
            for (from, to) in [
                (MAX_GAIN, -MAX_GAIN),
                (-MAX_GAIN, MAX_GAIN),
                (MAX_GAIN, 0.001),
            ] {
                let len = 1 << 16;
                let mut p = Param::new(from);
                p.ramp_to(to, len, c);
                let mut out = vec![0.0f32; len as usize];
                p.fill(&mut out, &mut Shapes::new(512));
                let worst = out
                    .iter()
                    .enumerate()
                    .map(|(pos, v)| within_bound(from, to, len, c, pos as u64, *v))
                    .fold(0.0, f64::max);
                assert!(
                    worst <= RAMP_TOLERANCE / 2.0,
                    "{c:?} {from}->{to}: {worst:e}"
                );
                assert_eq!(p.current(), to);
            }
        }
    }

    /// Random fills, skips, reads and new ramps of many gains through one `Shapes` give the bits
    /// each gets through nothing shared: a stretch of another curve, direction, length or position
    /// is never taken for its own.
    #[test]
    fn shared_shapes_vs_private() {
        struct Rng(u64);
        impl Rng {
            fn below(&mut self, m: u64) -> u64 {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 % m
            }
        }
        const LENS: [u64; 10] = [1, 2, 63, 64, 65, 100, 1000, 4096, 48000, 1 << 31];
        const GAINS: [f32; 6] = [0.0, 1.0, 0.25, MAX_GAIN, -1.0, 1e-5];
        let mut r = Rng(0x9E37_79B9_7F4A_7C15);
        for frames in [1usize, 7, 64, 512] {
            let mut shared = Shapes::new(frames);
            let mut private = Shapes::new(frames);
            let (mut a, mut b) = (vec![0.0f32; frames], vec![0.0f32; frames]);
            for round in 0..40 {
                shared.forget();
                let lens = if round % 2 == 0 { 4 } else { 10 };
                let mut ps: Vec<Param> = (0..12)
                    .map(|_| Param::new(GAINS[r.below(6) as usize]))
                    .collect();
                let mut qs = ps.clone();
                for _ in 0..600 {
                    let i = r.below(12) as usize;
                    private.forget();
                    match r.below(10) {
                        0 => {
                            let to = GAINS[r.below(6) as usize];
                            let len = LENS[r.below(lens) as usize];
                            let curve = ALL[r.below(5) as usize];
                            ps[i].ramp_to_in(to, len, curve, &mut shared);
                            qs[i].ramp_to_in(to, len, curve, &mut private);
                        }
                        1 => {
                            let n = r.below(200) as usize;
                            ps[i].advance(n);
                            qs[i].advance(n);
                        }
                        2 => {
                            let got = ps[i].current_in(&mut shared);
                            assert_eq!(got.to_bits(), qs[i].current_in(&mut private).to_bits());
                            assert_eq!(got.to_bits(), qs[i].current().to_bits());
                        }
                        _ => {
                            let n = 1 + r.below(frames as u64) as usize;
                            ps[i].fill(&mut a[..n], &mut shared);
                            qs[i].fill(&mut b[..n], &mut private);
                            for k in 0..n {
                                assert_eq!(a[k].to_bits(), b[k].to_bits(), "{frames} {round} {k}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Hour-long gain ramps at 192 kHz, sampled across their length, on every curve and on the
    /// hard ends: within the bound throughout and exactly on target at the end.
    #[test]
    fn hour_long_gain_ramps_stay_within_the_bound() {
        const LEN: u64 = 3600 * 192_000;
        const WINDOW: usize = 1 << 11;
        let ends = [
            (MAX_GAIN, 0.0f32),
            (1.0, 0.0),
            (0.0, 1.0),
            (MAX_GAIN, -MAX_GAIN),
            (0.001, 1.0),
            (MAX_GAIN, 1e-5),
            (1e-5, 1e-6),
        ];
        let starts = [0, LEN / 7, LEN / 2, LEN * 9 / 10, LEN - WINDOW as u64];
        let mut buf = vec![0.0f32; WINDOW];
        let mut shapes = Shapes::new(512);
        for c in ALL {
            for (from, to) in ends {
                let mut p = Param::new(from);
                p.ramp_to(to, LEN, c);
                for start in starts {
                    let mut q = p;
                    q.advance(start as usize);
                    for stretch in buf.chunks_mut(512) {
                        q.fill(stretch, &mut shapes);
                    }
                    for (k, v) in buf.iter().enumerate() {
                        within_bound(from, to, LEN, c, start + k as u64, *v);
                    }
                    if start == LEN - WINDOW as u64 {
                        assert_eq!(q.current().to_bits(), to.to_bits(), "{c:?}");
                        assert!(q.steady().is_some(), "{c:?} finishes");
                    }
                }
            }
        }
    }

    /// More shapes in a segment than the slots: each gain still gets its own ramp's values.
    #[test]
    fn more_ramp_shapes_than_slots_each_get_their_own_values() {
        let n = SHAPE_SLOTS as u64 * 2 + 1;
        let mut shapes = Shapes::new(32);
        let mut params: Vec<(u64, Param)> = (0..n)
            .map(|k| {
                let mut p = Param::new(0.25);
                p.ramp_to(1.0, 100 + k, ALL[k as usize % 5]);
                (k, p)
            })
            .collect();
        for block in 0..3u64 {
            for (k, p) in &mut params {
                let mut out = [0.0f32; 32];
                p.fill(&mut out, &mut shapes);
                for (i, v) in out.iter().enumerate() {
                    let pos = block * 32 + i as u64;
                    within_bound(0.25, 1.0, 100 + *k, ALL[*k as usize % 5], pos, *v);
                }
            }
        }
    }

    /// Filling thousands of ramps touches no allocator: `Shapes` was sized up front.
    #[test]
    fn filling_ramps_of_a_curve_allocates_nothing() {
        let mut shapes = Shapes::new(64);
        let mut p = Param::new(0.0);
        p.ramp_to(1.0, 1000, Curve::SCurve);
        let mut q = Param::new(1.0);
        q.ramp_to(0.0, 1000, Curve::SCurve);
        let mut out = [0.0f32; 64];
        crate::no_alloc_for_tests(|| {
            p.fill(&mut out, &mut shapes);
            q.fill(&mut out, &mut shapes);
        });
    }
}
