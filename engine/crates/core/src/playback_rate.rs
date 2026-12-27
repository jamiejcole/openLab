// SPDX-License-Identifier: GPL-3.0-or-later

//! How fast an Audio or Video cue's file plays (AUD-13; QLab 5 manual pp. 179-180), and the rate a
//! Fade cue takes its target to (p. 203).

use serde::{Deserialize, Serialize};

/// The slowest and the fastest a file plays.
pub const MIN_PLAYBACK_RATE: f64 = 0.03;
pub const MAX_PLAYBACK_RATE: f64 = 33.0;

/// As recorded: what a file without the field means.
pub(crate) fn one() -> f64 {
    1.0
}

/// How a cue has its file play: its rate, and whether the pitch stays as recorded.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Playback {
    pub rate: f64,
    pub keep_pitch: bool,
}

/// Whether a cue may have `rate`.
pub fn rate_ok(rate: f64) -> bool {
    (MIN_PLAYBACK_RATE..=MAX_PLAYBACK_RATE).contains(&rate)
}

/// `rate` as loaded from a file put within its range (not a number: 1); whether it was not.
pub(crate) fn repair_rate(rate: &mut f64) -> bool {
    if rate_ok(*rate) {
        return false;
    }
    *rate = if rate.is_finite() {
        rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)
    } else {
        1.0
    };
    true
}

/// A rate somebody typed or sent: one above 0 is held at the nearest the cue may have; anything
/// else is left as it is, to be refused.
pub(crate) fn hold_rate(rate: &mut f64) {
    if rate.is_finite() && *rate > 0.0 {
        *rate = rate.clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE);
    }
}

/// What a Fade cue does to its Audio or Video target's rate: takes it to `to` while `on`. `to` is
/// kept while off.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FadeRate {
    pub on: bool,
    pub to: f64,
}

impl Default for FadeRate {
    fn default() -> Self {
        Self { on: false, to: 1.0 }
    }
}

impl FadeRate {
    pub(crate) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
