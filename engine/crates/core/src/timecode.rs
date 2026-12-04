// SPDX-License-Identifier: GPL-3.0-or-later

//! A Timecode cue's frame rate, frame indices and labels (CT-33; QLab 5 manual pp. 378-379).
//!
//! A frame index counts the frames since 0:00:00:00 at the rate's nominal (label) rate. For a
//! drop-frame rate the dropped labels (frames 0 and 1 of every minute but each tenth) are not
//! counted, so every index has a label and an index never holds a dropped one. The cue runs at
//! the rate's real rate: the nominal one, or the nominal one × 1000/1001 for the pulled-down
//! rates.

use serde::{Deserialize, Serialize};

/// The frame rates a Timecode cue sends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TimecodeRate {
    #[serde(rename = "fps_23_976")]
    Fps23_976,
    #[serde(rename = "fps_24")]
    Fps24,
    #[serde(rename = "fps_24_975")]
    Fps24_975,
    #[serde(rename = "fps_25")]
    Fps25,
    #[serde(rename = "fps_29_97_df")]
    Fps29_97Df,
    #[default]
    #[serde(rename = "fps_29_97_nd")]
    Fps29_97Nd,
    #[serde(rename = "fps_30_df")]
    Fps30Df,
    #[serde(rename = "fps_30_nd")]
    Fps30Nd,
}

/// Frames in ten minutes of a drop-frame rate: 18000 labels less two in nine of the minutes.
const DF_FRAMES_PER_TEN_MINUTES: u32 = 17_982;
/// Frames in one minute of a drop-frame rate whose labels are dropped (not the tenth).
const DF_FRAMES_PER_DROP_MINUTE: u32 = 1_798;

/// A new Timecode cue's start: 1:00:00:00 at 29.97 non-drop (QLab 5 manual p. 378).
pub const NEW_TIMECODE_START_FRAME: u32 = 108_000;
/// A new Timecode cue's end: 2:00:00:00 at 29.97 non-drop.
pub const NEW_TIMECODE_END_FRAME: u32 = 216_000;

impl TimecodeRate {
    /// Every rate, in the order a menu lists them.
    pub const ALL: [Self; 8] = [
        Self::Fps23_976,
        Self::Fps24,
        Self::Fps24_975,
        Self::Fps25,
        Self::Fps29_97Df,
        Self::Fps29_97Nd,
        Self::Fps30Df,
        Self::Fps30Nd,
    ];

    /// The frames each second of its labels counts: 24, 25 or 30.
    pub fn nominal_fps(self) -> u32 {
        match self {
            Self::Fps23_976 | Self::Fps24 => 24,
            Self::Fps24_975 | Self::Fps25 => 25,
            Self::Fps29_97Df | Self::Fps29_97Nd | Self::Fps30Df | Self::Fps30Nd => 30,
        }
    }

    /// Whether it runs 1000/1001 slower than its labels.
    pub fn pulled_down(self) -> bool {
        matches!(
            self,
            Self::Fps23_976 | Self::Fps24_975 | Self::Fps29_97Df | Self::Fps29_97Nd
        )
    }

    /// Whether its labels drop frames 0 and 1 of each minute but every tenth.
    pub fn drop_frame(self) -> bool {
        matches!(self, Self::Fps29_97Df | Self::Fps30Df)
    }

    /// The real frame rate as a fraction `(numerator, denominator)` of frames per second.
    pub fn real_fps_ratio(self) -> (u64, u64) {
        let nominal = u64::from(self.nominal_fps());
        if self.pulled_down() {
            (nominal * 1000, 1001)
        } else {
            (nominal, 1)
        }
    }

    /// The real frame rate, frames per second.
    pub fn real_fps(self) -> f64 {
        let (n, d) = self.real_fps_ratio();
        n as f64 / d as f64
    }

    /// Frames in 24 hours of labels.
    pub fn frames_per_day(self) -> u32 {
        if self.drop_frame() {
            DF_FRAMES_PER_TEN_MINUTES * 6 * 24
        } else {
            self.nominal_fps() * 86_400
        }
    }

    /// The largest frame index: 23:59:59 and the last frame.
    pub fn max_frame(self) -> u32 {
        self.frames_per_day() - 1
    }

    /// The label number (frames since 0:00:00:00 counting every label, dropped ones too) of
    /// frame index `frame`, which is at most [`Self::max_frame`].
    fn label_number(self, frame: u32) -> u32 {
        if !self.drop_frame() {
            return frame;
        }
        let tens = frame / DF_FRAMES_PER_TEN_MINUTES;
        let rest = frame % DF_FRAMES_PER_TEN_MINUTES;
        let dropped_in_ten = if rest < 2 {
            0
        } else {
            2 * ((rest - 2) / DF_FRAMES_PER_DROP_MINUTE)
        };
        frame + 18 * tens + dropped_in_ten
    }

    /// The hours, minutes, seconds and frames frame index `frame` is labelled with (clamped to
    /// [`Self::max_frame`]).
    pub fn fields(self, frame: u32) -> (u32, u32, u32, u32) {
        let n = self.label_number(frame.min(self.max_frame()));
        let fps = self.nominal_fps();
        let frames = n % fps;
        let secs = n / fps;
        (secs / 3600, (secs / 60) % 60, secs % 60, frames)
    }

    /// The label of frame index `frame`: `H:MM:SS:FF`, `;` before the frames for a drop-frame
    /// rate (hours not padded).
    pub fn label(self, frame: u32) -> String {
        let (h, m, s, f) = self.fields(frame);
        let sep = if self.drop_frame() { ';' } else { ':' };
        format!("{h}:{m:02}:{s:02}{sep}{f:02}")
    }

    /// The frame index of a label: hours (below 24), minutes, seconds and frames in range, and
    /// not a dropped label. `None` otherwise.
    pub fn frame_of(self, h: u32, m: u32, s: u32, f: u32) -> Option<u32> {
        let fps = self.nominal_fps();
        if h >= 24 || m >= 60 || s >= 60 || f >= fps {
            return None;
        }
        let minutes = h * 60 + m;
        let number = (minutes * 60 + s) * fps + f;
        if !self.drop_frame() {
            return Some(number);
        }
        if s == 0 && f < 2 && !m.is_multiple_of(10) {
            return None;
        }
        Some(number - 2 * (minutes - minutes / 10))
    }

    /// The frame index of a label written `H:MM:SS:FF` or `H:MM:SS;FF` (either separator before
    /// the frames, at any rate). `None` for anything else or a label [`Self::frame_of`] refuses.
    pub fn parse(self, label: &str) -> Option<u32> {
        let mut parts = label.trim().split([':', ';']);
        let mut next = || -> Option<u32> {
            let p = parts.next()?;
            if p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()
        };
        let (h, m, s, f) = (next()?, next()?, next()?, next()?);
        if parts.next().is_some() {
            return None;
        }
        self.frame_of(h, m, s, f)
    }

    /// The index at rate `to` of the label frame `frame` has at this rate, so a rate change keeps
    /// what the fields read (QLab 5, issue flow): frames past `to`'s last frame of a second are
    /// that last frame (`:29` is `:24` at 25 fps), and a label `to` drops is the next one it has
    /// (`1:01:00;00` is `1:01:00;02`).
    pub fn relabel(self, to: Self, frame: u32) -> u32 {
        let (h, m, s, f) = self.fields(frame);
        let f = f.min(to.nominal_fps() - 1);
        to.frame_of(h, m, s, f)
            .or_else(|| to.frame_of(h, m, s, 2))
            .unwrap_or(to.max_frame())
            .min(to.max_frame())
    }

    /// Seconds from frame `start` to frame `end` at the real rate (0 when `end` is before it).
    pub fn seconds_between(self, start: u32, end: u32) -> f64 {
        f64::from(end.saturating_sub(start)) / self.real_fps()
    }

    /// How long a Timecode cue's LTC sounds from `start` to `end`: its frames, then the edge
    /// that closes the last one (a reader needs it to read that frame) and the rest of that
    /// bit's time, falling silent. 0 when `end` is not after `start`.
    pub fn sounding_seconds(self, start: u32, end: u32) -> f64 {
        if end <= start {
            return 0.0;
        }
        self.seconds_between(start, end) + 1.0 / (80.0 * self.real_fps())
    }

    /// The end frame that makes a cue starting at `start` last `seconds` (rounded to a whole
    /// frame), within [`Self::max_frame`]. `None` for a time that is not finite or negative.
    pub fn end_for(self, start: u32, seconds: f64) -> Option<u32> {
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let frames = (seconds * self.real_fps()).round();
        let end = f64::from(start) + frames;
        let max = self.max_frame();
        Some(if end >= f64::from(max) {
            max
        } else {
            end as u32
        })
    }
}

/// A Timecode cue's frames as every edit stores them: each index within the rate's day, and an
/// end at the start stored as none (QLab 5 manual p. 379: no duration runs until stopped). An end
/// before the start is left for validation to refuse.
pub fn normalize_frames(rate: TimecodeRate, start: &mut u32, end: &mut Option<u32>) {
    let max = rate.max_frame();
    *start = (*start).min(max);
    if let Some(e) = end {
        *e = (*e).min(max);
    }
    if *end == Some(*start) {
        *end = None;
    }
}

/// A Timecode cue's frames put within its rate's day as a show file is loaded: each index at
/// most the rate's last frame, and an end before the start dropped (it runs until stopped), with
/// the fields it changed; an end at the start is stored as none without a warning.
pub fn repair_frames(
    rate: TimecodeRate,
    start: &mut u32,
    end: &mut Option<u32>,
) -> Vec<&'static str> {
    let mut changed = Vec::new();
    let max = rate.max_frame();
    if *start > max {
        *start = max;
        changed.push("start_frame");
    }
    if let Some(e) = end
        && *e > max
    {
        *e = max;
        changed.push("end_frame");
    }
    if end.is_some_and(|e| e < *start) {
        *end = None;
        if !changed.contains(&"end_frame") {
            changed.push("end_frame");
        }
    }
    if *end == Some(*start) {
        *end = None;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_frame_minute_boundaries() {
        let r = TimecodeRate::Fps29_97Df;
        let a = r.parse("0:00:59;29").unwrap();
        assert_eq!(r.label(a + 1), "0:01:00;02");
        let b = r.parse("0:09:59;29").unwrap();
        assert_eq!(r.label(b + 1), "0:10:00;00");
        assert_eq!(r.parse("0:01:00;00"), None);
        assert_eq!(r.parse("0:01:00;01"), None);
    }
}
