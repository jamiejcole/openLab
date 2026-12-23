// SPDX-License-Identifier: GPL-3.0-or-later

//! Where an Audio or Video cue's media starts and ends, its slices and how often each plays, and
//! its built-in fades: each edit of the Time & Loops tab, and what it refuses.

use std::num::NonZeroU32;

use openlab_core::{
    BuiltInFadeShape, CueKind, CurvePoint, CurveShape, CurveType, FadeCurve, FadeSpec,
    MAX_PLAYBACK_RATE, MAX_SLICE_MARKERS, MIN_PLAYBACK_RATE, PlayCount, SliceMarker,
};

use crate::strings;

/// The least time between the trims and the slice markers.
pub const MIN_LENGTH: f64 = 0.05;
/// How near counts as at the least time apart.
const SLACK: f64 = 1e-9;
/// The length the built-in fades get when they are turned on, each way.
pub const DEFAULT_FADE: f64 = 1.0;
/// The most times a slice can be played.
pub const MOST_PLAYS: u32 = 1_000_000;

/// The timing fields of an Audio or Video cue.
pub struct Timing<'a> {
    pub start: &'a mut f64,
    pub end: &'a mut Option<f64>,
    pub fade_in: &'a mut FadeSpec,
    pub fade_out: &'a mut FadeSpec,
    pub slices: &'a mut Vec<SliceMarker>,
    pub last: &'a mut PlayCount,
    /// An Audio cue's own fade shape.
    pub shape: Option<&'a mut Option<Box<BuiltInFadeShape>>>,
    /// A Video cue's last frame stays up.
    pub hold: Option<&'a mut bool>,
    /// How fast the file plays, and whether the pitch stays at it.
    pub rate: &'a mut f64,
    pub keep_pitch: &'a mut bool,
}

pub fn timing(kind: &mut CueKind) -> Option<Timing<'_>> {
    match kind {
        CueKind::Audio {
            start_time,
            end_time,
            fade_in,
            fade_out,
            fade_shape,
            slices,
            last_slice_play_count,
            rate,
            preserve_pitch,
            ..
        } => Some(Timing {
            start: start_time,
            end: end_time,
            fade_in,
            fade_out,
            slices,
            last: last_slice_play_count,
            shape: Some(fade_shape),
            hold: None,
            rate,
            keep_pitch: preserve_pitch,
        }),
        CueKind::Video { timing, .. } => {
            let t = &mut **timing;
            Some(Timing {
                start: &mut t.start_time,
                end: &mut t.end_time,
                fade_in: &mut t.fade_in,
                fade_out: &mut t.fade_out,
                slices: &mut t.slices,
                last: &mut t.last_slice_play_count,
                shape: None,
                hold: Some(&mut t.hold_at_end),
                rate: &mut t.rate,
                keep_pitch: &mut t.preserve_pitch,
            })
        }
        _ => None,
    }
}

/// A copy of what a cue's timing reads, to look at.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub start: f64,
    pub end: Option<f64>,
    pub fade_in: FadeSpec,
    pub fade_out: FadeSpec,
    pub slices: Vec<SliceMarker>,
    pub last: PlayCount,
    pub shape: Option<Option<BuiltInFadeShape>>,
    pub hold: Option<bool>,
    pub rate: f64,
    pub keep_pitch: bool,
}

pub fn seen(kind: &CueKind) -> Option<Seen> {
    let mut kind = kind.clone();
    let t = timing(&mut kind)?;
    Some(Seen {
        start: *t.start,
        end: *t.end,
        fade_in: *t.fade_in,
        fade_out: *t.fade_out,
        slices: t.slices.clone(),
        last: *t.last,
        shape: t.shape.map(|s| s.as_deref().cloned()),
        hold: t.hold.map(|h| *h),
        rate: *t.rate,
        keep_pitch: *t.keep_pitch,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Start(f64),
    /// `None`: the end of the file.
    End(Option<f64>),
    /// How the cue plays; with slices, how its last slice does.
    PlayCount(PlayCount),
    /// New markers; each splits a slice, whose first part plays once.
    AddSlices(Vec<f64>),
    MoveSlice {
        from: f64,
        to: f64,
    },
    RemoveSlice(f64),
    ClearSlices,
    /// The play count of the slice the marker at this time ends.
    SliceCount(f64, PlayCount),
    /// The built-in fades' lengths (0: none), and the curve of both; `None` keeps what is there.
    Fades {
        fade_in: Option<f64>,
        fade_out: Option<f64>,
        curve: Option<FadeCurve>,
    },
    /// The fade in's (`rising`) or the fade out's points.
    FadePoints {
        rising: bool,
        points: Vec<CurvePoint>,
    },
    /// Both fades' shape: straight lines or custom.
    FadeKind(CurveType),
    /// The fades kept to the trims, or to the file's start and end.
    FadeLock(bool),
    Hold(bool),
    /// How fast the file plays (already within the limits).
    Rate(f64),
    KeepPitch(bool),
}

/// A shape of its own for an Audio cue's fades: straight, kept to the trims.
/// The built-in fades' shape before one is stored: straight lines, kept to the trims.
pub fn straight() -> BuiltInFadeShape {
    let line = CurveShape {
        kind: CurveType::Linear,
        ..CurveShape::default()
    };
    BuiltInFadeShape {
        rising: line.clone(),
        falling: line,
        lock: true,
    }
}

/// Makes `change` to the cue's timing. A marker that is no longer there, or a place too near
/// another, changes nothing.
pub fn apply(change: &Change, kind: &mut CueKind) {
    let Some(t) = timing(kind) else {
        return;
    };
    let start = *t.start;
    let end = t.end.unwrap_or(f64::INFINITY);
    let fits = |at: f64, others: &[SliceMarker]| {
        let near = MIN_LENGTH - SLACK;
        at - start >= near && end - at >= near && others.iter().all(|m| (m.time - at).abs() >= near)
    };
    let index =
        |slices: &[SliceMarker], at: f64| slices.iter().position(|m| (m.time - at).abs() < SLACK);
    match change {
        Change::Start(at) => *t.start = *at,
        Change::End(at) => *t.end = *at,
        Change::PlayCount(n) => *t.last = *n,
        Change::Rate(rate) => *t.rate = *rate,
        Change::KeepPitch(on) => *t.keep_pitch = *on,
        Change::Hold(on) => {
            if let Some(hold) = t.hold {
                *hold = *on;
            }
        }
        Change::AddSlices(times) => {
            for at in times {
                if t.slices.len() < MAX_SLICE_MARKERS && fits(*at, t.slices) {
                    let i = t
                        .slices
                        .iter()
                        .position(|m| m.time > *at)
                        .unwrap_or(t.slices.len());
                    let once = PlayCount::Times(NonZeroU32::MIN);
                    t.slices.insert(
                        i,
                        SliceMarker {
                            time: *at,
                            play_count: once,
                        },
                    );
                }
            }
        }
        Change::MoveSlice { from, to } => {
            let Some(i) = index(t.slices, *from) else {
                return;
            };
            let before = i
                .checked_sub(1)
                .and_then(|b| t.slices.get(b))
                .map_or(f64::NEG_INFINITY, |m| m.time);
            let after = t.slices.get(i + 1).map_or(f64::INFINITY, |m| m.time);
            let mut others = t.slices.clone();
            others.remove(i);
            // Only between the same neighbours: a move never takes a count to another slice.
            if *to > before
                && *to < after
                && fits(*to, &others)
                && let Some(marker) = t.slices.get_mut(i)
            {
                marker.time = *to;
            }
        }
        Change::RemoveSlice(at) => {
            if let Some(i) = index(t.slices, *at) {
                t.slices.remove(i);
            }
        }
        Change::ClearSlices => t.slices.clear(),
        Change::SliceCount(at, n) => {
            if let Some(marker) = index(t.slices, *at).and_then(|i| t.slices.get_mut(i)) {
                marker.play_count = *n;
            }
        }
        Change::Fades {
            fade_in,
            fade_out,
            curve,
        } => {
            for (spec, length) in [(t.fade_in, fade_in), (t.fade_out, fade_out)] {
                if let Some(length) = length {
                    spec.duration = *length;
                }
                if let Some(curve) = curve {
                    spec.curve = *curve;
                }
            }
        }
        Change::FadePoints { rising, points } => {
            if let Some(shape) = t.shape {
                let own = shape.get_or_insert_with(|| Box::new(straight()));
                let side = if *rising {
                    &mut own.rising
                } else {
                    &mut own.falling
                };
                side.points.clone_from(points);
            }
        }
        Change::FadeKind(kind) => {
            if let Some(shape) = t.shape {
                let own = shape.get_or_insert_with(|| Box::new(straight()));
                own.rising.kind = *kind;
                own.falling.kind = *kind;
            }
        }
        Change::FadeLock(on) => {
            if let Some(shape) = t.shape {
                shape.get_or_insert_with(|| Box::new(straight())).lock = *on;
            }
        }
    }
}

impl Seen {
    /// The end of what plays: the end trim, or the file's end.
    pub fn end_or(&self, file: Option<f64>) -> Option<f64> {
        self.end.or(file)
    }

    /// Where a start trim dragged to `at` stops: short of the first marker, or of the end.
    pub fn start_near(&self, at: f64, file: Option<f64>) -> f64 {
        let first = self.slices.first().map(|m| m.time);
        let end = first.or(self.end_or(file)).unwrap_or(f64::INFINITY);
        round_ms(at.min(end - MIN_LENGTH).max(0.0))
    }

    /// Where an end trim dragged to `at` stops: past the last marker, or the start, inside the file.
    pub fn end_near(&self, at: f64, file: f64) -> f64 {
        let from = self.slices.last().map_or(self.start, |m| m.time);
        round_ms(at.min(file).max((from + MIN_LENGTH).min(file)))
    }

    /// Where the marker at `from` dragged to `at` stops: short of its neighbours, the trims among
    /// them. It stays where they leave it no room.
    pub fn marker_near(&self, from: f64, at: f64, file: Option<f64>) -> f64 {
        let Some(i) = self
            .slices
            .iter()
            .position(|m| (m.time - from).abs() < SLACK)
        else {
            return from;
        };
        let before = i.checked_sub(1).and_then(|b| self.slices.get(b));
        let after = self.slices.get(i + 1).map(|m| m.time);
        let low = before.map_or(self.start, |m| m.time) + MIN_LENGTH;
        let high = after.or(self.end_or(file)).unwrap_or(f64::INFINITY) - MIN_LENGTH;
        if low > high {
            return from;
        }
        // To the millisecond, unless that is past a neighbour.
        round_ms(at.max(low).min(high)).max(low).min(high)
    }

    /// Why the start trim cannot be at `at`.
    pub fn start_refusal(&self, at: f64, file: Option<f64>) -> Option<&'static str> {
        // Until the file's length is known only an end trim bounds the start; the engine reads a
        // start past the file's end as a problem of the cue.
        let end = self.end_or(file).unwrap_or(f64::INFINITY);
        if at > end - MIN_LENGTH + SLACK || at < 0.0 {
            return Some(strings::TRIM_ORDER);
        }
        if self
            .slices
            .first()
            .is_some_and(|m| at > m.time - MIN_LENGTH + SLACK)
        {
            return Some(strings::TRIM_SLICES);
        }
        None
    }

    /// Why the end trim cannot be at `at`.
    pub fn end_refusal(&self, at: f64) -> Option<&'static str> {
        if at < self.start + MIN_LENGTH - SLACK {
            return Some(strings::TRIM_ORDER);
        }
        if self
            .slices
            .last()
            .is_some_and(|m| at < m.time + MIN_LENGTH - SLACK)
        {
            return Some(strings::TRIM_SLICES);
        }
        None
    }

    /// The end trim for `at`: at or past the file's end, none.
    pub fn end_value(at: f64, file: Option<f64>) -> Option<f64> {
        if file.is_some_and(|f| at >= f) {
            None
        } else {
            Some(at)
        }
    }

    /// The new markers wanted at `times` that can be: inside the trims and off every marker.
    pub fn new_slices(&self, times: &[f64], file: Option<f64>) -> Result<Vec<f64>, &'static str> {
        let end = self.end_or(file).unwrap_or(f64::INFINITY);
        let mut bounds = vec![self.start, end];
        bounds.extend(self.slices.iter().map(|m| m.time));
        let wanted: Vec<f64> = times
            .iter()
            .copied()
            .filter(|at| *at > self.start && *at < end)
            .filter(|at| bounds.iter().all(|b| (b - at).abs() >= MIN_LENGTH - SLACK))
            .collect();
        if wanted.is_empty() {
            return Err(strings::SLICE_PLACE);
        }
        if self.slices.len() + wanted.len() > MAX_SLICE_MARKERS {
            return Err(strings::TOO_MANY_SLICES);
        }
        Ok(wanted)
    }

    pub fn has_fades(&self) -> bool {
        self.fade_in.duration > 0.0 || self.fade_out.duration > 0.0
    }

    /// The fades as they are turned on: each a second, at most a quarter of what plays.
    pub fn fades_on(&self, file: Option<f64>) -> f64 {
        let length = self
            .end_or(file)
            .map_or(4.0 * DEFAULT_FADE, |e| e - self.start);
        round_ms((length / 4.0).clamp(0.0, DEFAULT_FADE))
    }

    /// The span the fades lie in: the trims, or the whole file while the fades are not locked
    /// to them.
    pub fn fade_span(&self, file: Option<f64>) -> Option<(f64, f64)> {
        let locked = self
            .shape
            .as_ref()
            .is_none_or(|s| s.as_ref().is_none_or(|s| s.lock));
        if locked {
            Some((self.start, self.end_or(file)?))
        } else {
            Some((0.0, file?))
        }
    }
}

/// What a typed play count means: a whole number; 0 skips the slice, `inf` or a letter plays it
/// until it is devamped.
pub fn play_count(text: &str) -> Result<PlayCount, &'static str> {
    let text = text.trim();
    if text.chars().any(|c| c.is_alphabetic() || c == '\u{221e}') {
        return Ok(PlayCount::Endless);
    }
    let n: u32 = text.parse().map_err(|_| strings::BAD_COUNT)?;
    match NonZeroU32::new(n) {
        Some(_) if n > MOST_PLAYS => Err(strings::BAD_COUNT),
        Some(n) => Ok(PlayCount::Times(n)),
        None => Ok(PlayCount::Skip),
    }
}

pub fn round_ms(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

/// The rate a typed text stands for, held within the limits and kept to thousandths: a plain
/// decimal number above 0. Anything else is no rate.
pub fn parse_rate(text: &str) -> Result<f64, &'static str> {
    let t = text.trim().replace(',', ".");
    let plain = !t.is_empty()
        && t != "."
        && t.matches('.').count() <= 1
        && t.chars().all(|c| c == '.' || c.is_ascii_digit());
    let value: f64 = t.parse().ok().filter(|_| plain).ok_or(strings::BAD_RATE)?;
    if !value.is_finite() || value <= 0.0 {
        return Err(strings::BAD_RATE);
    }
    Ok(((value * 1000.0).round() / 1000.0).clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE))
}

/// A rate as a field shows it: up to three decimals, no trailing zeros.
pub fn rate_text(rate: f64) -> String {
    let text = format!("{rate:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn audio() -> CueKind {
        serde_json::from_value(serde_json::json!({
            "type": "audio", "media": null, "patch": "00000000-0000-0000-0000-000000000001",
            "start_time": 1.0, "end_time": 9.0,
            "fade_in": {"duration": 0.0, "curve": "linear"},
            "fade_out": {"duration": 0.0, "curve": "linear"},
            "slices": [], "last_slice_play_count": 1,
            "levels": {"master_db": 0.0, "outputs": [], "crosspoints": [], "gangs": []},
            "preload": false
        }))
        .unwrap()
    }

    #[test]
    fn slices_split_where_there_is_room_and_move_only_between_their_neighbours() {
        let mut kind = audio();
        apply(&Change::AddSlices(vec![3.0, 3.01, 5.0, 8.99]), &mut kind);
        let s = seen(&kind).unwrap();
        assert_eq!(
            s.slices.iter().map(|m| m.time).collect::<Vec<_>>(),
            [3.0, 5.0]
        );
        apply(&Change::SliceCount(5.0, PlayCount::Endless), &mut kind);
        apply(&Change::MoveSlice { from: 3.0, to: 6.0 }, &mut kind);
        apply(&Change::MoveSlice { from: 3.0, to: 4.0 }, &mut kind);
        let s = seen(&kind).unwrap();
        assert_eq!(s.slices[0].time, 4.0);
        assert_eq!(s.slices[1].play_count, PlayCount::Endless);
        assert_eq!(s.start_refusal(3.98, None), Some(strings::TRIM_SLICES));
        assert_eq!(s.end_refusal(5.02), Some(strings::TRIM_SLICES));
        assert_eq!(s.new_slices(&[4.02], None), Err(strings::SLICE_PLACE));
        assert_eq!(Seen::end_value(20.0, Some(12.0)), None);
        apply(&Change::RemoveSlice(4.0), &mut kind);
        assert_eq!(seen(&kind).unwrap().slices.len(), 1);
    }

    #[test]
    fn counts_and_fades_read_as_the_tab_types_them() {
        assert_eq!(play_count("0"), Ok(PlayCount::Skip));
        assert_eq!(play_count("inf"), Ok(PlayCount::Endless));
        assert_eq!(play_count("1000001"), Err(strings::BAD_COUNT));
        let mut kind = audio();
        let s = seen(&kind).unwrap();
        assert_eq!(s.fades_on(None), 1.0);
        apply(&Change::FadeLock(false), &mut kind);
        let s = seen(&kind).unwrap();
        assert_eq!(s.fade_span(Some(12.0)), Some((0.0, 12.0)));
        assert_eq!(s.shape.unwrap().unwrap().rising.kind, CurveType::Linear);
    }
}
