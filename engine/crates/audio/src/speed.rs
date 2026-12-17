// SPDX-License-Identifier: GPL-3.0-or-later

//! How fast a file plays (AUD-13): a rate, and whether its pitch is kept.
//!
//! A file that plays at a rate other than 1 is stretched or resampled on the disk threads, so
//! the mixer, the slice table and everything dated in voice frames count *played* frames: device
//! frames as heard. File frame `p` (at the device rate) plays on played frame `p / rate`.

pub use openlab_core::{MAX_PLAYBACK_RATE as MAX_RATE, MIN_PLAYBACK_RATE as MIN_RATE};

use crate::decode::MediaInfo;

/// A playback rate and whether the pitch stays as recorded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speed {
    rate: f64,
    preserve_pitch: bool,
}

impl Default for Speed {
    fn default() -> Self {
        Self::ONE
    }
}

impl Speed {
    /// As recorded.
    pub const ONE: Self = Speed {
        rate: 1.0,
        preserve_pitch: false,
    };

    /// `rate` is held between [`MIN_RATE`] and [`MAX_RATE`]; one that is not a number is 1.
    pub fn new(rate: f64, preserve_pitch: bool) -> Self {
        if !rate.is_finite() {
            return Self::ONE;
        }
        Speed {
            rate: rate.clamp(MIN_RATE, MAX_RATE),
            preserve_pitch,
        }
    }

    pub fn rate(self) -> f64 {
        self.rate
    }

    pub fn preserve_pitch(self) -> bool {
        self.preserve_pitch
    }

    /// Plays as recorded, whatever `preserve_pitch` says.
    pub fn is_one(self) -> bool {
        self.rate == 1.0
    }

    /// File frames (or seconds) `x` as played ones.
    pub fn played(self, x: f64) -> f64 {
        x / self.rate
    }

    /// Played frames (or seconds) `x` as ones of the file.
    pub fn in_file(self, x: f64) -> f64 {
        x * self.rate
    }

    /// Frame `frame` of the file in the frames it is played as.
    pub fn played_frame(self, frame: u64) -> u64 {
        round_frames(self.played(frame as f64))
    }

    /// Played frame `frame` in frames of the file.
    pub fn file_frame(self, frame: u64) -> u64 {
        round_frames(self.in_file(frame as f64))
    }
}

/// `x` rounded to the nearest whole frame, 0 for a negative or meaningless one.
pub(crate) fn round_frames(x: f64) -> u64 {
    // A float cast saturates and turns NaN into 0.
    x.round() as u64
}

impl MediaInfo {
    /// Exact length in played frames on a device at `device_rate`: [`Self::frames_at`] for a
    /// file played as recorded, that divided by the rate otherwise (at least one frame).
    /// Disk streams play exactly this many frames.
    pub fn frames_at_speed(&self, device_rate: u32, speed: Speed) -> u64 {
        if speed.is_one() || self.frames == 0 {
            return self.frames_at(device_rate);
        }
        if self.sample_rate == 0 {
            return 0;
        }
        let secs = self.frames as f64 / f64::from(self.sample_rate);
        round_frames(speed.played(secs * f64::from(device_rate))).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_rate_is_held_to_its_range_and_never_a_non_number() {
        assert_eq!(Speed::new(0.0, true).rate(), MIN_RATE);
        assert_eq!(Speed::new(-4.0, true).rate(), MIN_RATE);
        assert_eq!(Speed::new(1e9, true).rate(), MAX_RATE);
        assert_eq!(Speed::new(f64::NAN, true), Speed::ONE);
        assert_eq!(Speed::new(f64::INFINITY, true), Speed::ONE);
    }

    #[test]
    fn a_files_played_length_is_its_length_over_the_rate() {
        let info = MediaInfo {
            channels: 2,
            sample_rate: 44_100,
            frames: 441_000,
            duration: Duration::from_secs(10),
        };
        let at = |rate| info.frames_at_speed(48_000, Speed::new(rate, false));
        assert_eq!(at(1.0), info.frames_at(48_000));
        assert_eq!(at(2.0), 240_000);
        assert_eq!(at(0.5), 960_000);
        let short = MediaInfo { frames: 3, ..info };
        assert_eq!(short.frames_at_speed(48_000, Speed::new(33.0, false)), 1);
    }
}
