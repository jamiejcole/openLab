// SPDX-License-Identifier: GPL-3.0-or-later

//! Following incoming timecode (TRG-04, CUE-09; QLab 5 manual pp. 128-130, 134-135, 357-358):
//! a cue list's timecode settings and a cue's timecode trigger, as a show file stores them, and
//! the checks every path that makes them runs.
//!
//! A list follows LTC read from one channel of an audio input patch's device, or MTC read from
//! a MIDI input. Its SMPTE format names a label rate and its video-speed twin (30 non-drop
//! reads 29.97 non-drop too): triggers are matched on labels, so either speed lines up.

use serde::{Deserialize, Serialize};

use crate::TimecodeRate;
use crate::model::InputPatchId;

/// Seconds a list may freewheel through a dropout, at most (manual p. 135).
pub const MAX_FREEWHEEL_SECONDS: f64 = 2.0;
/// The longest lookback a list's "precede by X seconds" start takes: a day.
pub const MAX_LOOKBACK_SECONDS: f64 = 86_400.0;
/// Input channels an LTC source names: 1 to this (an input device's channels read).
pub const MAX_TIMECODE_CHANNEL: u16 = 64;

/// The SMPTE format a list follows: a label rate and its video-speed twin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TimecodeFormat {
    /// 24 fps, or 23.976.
    #[serde(rename = "fps_24")]
    Fps24,
    /// 25 fps, or 24.975.
    #[serde(rename = "fps_25")]
    Fps25,
    /// 30 fps drop-frame, or 29.97 drop-frame.
    #[serde(rename = "fps_30_df")]
    Fps30Df,
    /// 30 fps non-drop, or 29.97 non-drop: a new list's (manual p. 134 shot).
    #[default]
    #[serde(rename = "fps_30_nd")]
    Fps30Nd,
}

impl TimecodeFormat {
    pub const ALL: [Self; 4] = [Self::Fps24, Self::Fps25, Self::Fps30Df, Self::Fps30Nd];

    /// The rate whose labels it reads (either speed has the same labels).
    pub fn labels(self) -> TimecodeRate {
        match self {
            Self::Fps24 => TimecodeRate::Fps24,
            Self::Fps25 => TimecodeRate::Fps25,
            Self::Fps30Df => TimecodeRate::Fps30Df,
            Self::Fps30Nd => TimecodeRate::Fps30Nd,
        }
    }

    /// The format whose labels a stream of `nominal` frames a second, drop-frame or not, has.
    pub fn of_stream(nominal: u32, drop_frame: bool) -> Option<Self> {
        match (nominal, drop_frame) {
            (24, false) => Some(Self::Fps24),
            (25, false) => Some(Self::Fps25),
            (30, true) => Some(Self::Fps30Df),
            (30, false) => Some(Self::Fps30Nd),
            _ => None,
        }
    }

    /// Frames a second a Real Time trigger is counted in: the format's real speed, which for
    /// drop-frame is 29.97 (the rate drop-frame labels keep up with real time at).
    pub fn real_time_fps(self) -> f64 {
        match self {
            Self::Fps24 => 24.0,
            Self::Fps25 => 25.0,
            Self::Fps30Df => 30_000.0 / 1001.0,
            Self::Fps30Nd => 30.0,
        }
    }
}

/// Which timecode a list listens for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimecodeKind {
    /// MIDI timecode from a MIDI input: a new list's (shot `inspector.cue-list.timecode`).
    #[default]
    Mtc,
    /// Linear timecode from an audio input channel.
    Ltc,
}

/// What a list does with cues whose triggers come before the first frame it reads (manual
/// p. 135). A cue whose run would have ended before the lookback never starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimecodeStart {
    /// Only cues that would still be running start, from where they would be.
    DoNotStart,
    /// Cues whose triggers fall in the minute before the first frame.
    RecentMinute,
    /// Cues whose triggers fall in the hour before the first frame.
    RecentHour,
    /// Cues whose triggers fall in the list's lookback seconds before the first frame.
    Lookback,
    /// Every cue whose trigger comes before the first frame: a new list's.
    #[default]
    AllEarlier,
}

/// What a list does with the cues timecode started when the code stops, once the freewheel
/// time has passed (manual p. 135).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimecodeStop {
    /// A new list's.
    #[default]
    Pause,
    Stop,
    Nothing,
}

/// A cue list's Timecode tab (manual p. 134).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimecodeSync {
    /// "Sync cues in this list to incoming timecode".
    pub sync: bool,
    pub kind: TimecodeKind,
    pub format: TimecodeFormat,
    /// LTC: the audio input patch whose device it reads; `None`: no source.
    pub input_patch: Option<InputPatchId>,
    /// LTC: the device channel read, from 1.
    pub channel: u16,
    /// MTC: the MIDI input it reads, by name; `None`: no source.
    pub midi_device: Option<String>,
    pub on_start: TimecodeStart,
    /// Seconds a [`TimecodeStart::Lookback`] start reaches back, 0 to [`MAX_LOOKBACK_SECONDS`].
    pub lookback: f64,
    pub on_stop: TimecodeStop,
    /// Seconds a dropout is ridden through before the on-stop choice applies, 0 to
    /// [`MAX_FREEWHEEL_SECONDS`].
    pub freewheel: f64,
}

impl Default for TimecodeSync {
    fn default() -> Self {
        Self {
            sync: false,
            kind: TimecodeKind::Mtc,
            format: TimecodeFormat::Fps30Nd,
            input_patch: None,
            channel: 1,
            midi_device: None,
            on_start: TimecodeStart::AllEarlier,
            lookback: 5.0,
            on_stop: TimecodeStop::Pause,
            freewheel: 0.25,
        }
    }
}

impl TimecodeSync {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the list follows a source: synced, with one named for its kind.
    pub fn follows(&self) -> bool {
        self.sync
            && match self.kind {
                TimecodeKind::Ltc => self.input_patch.is_some(),
                TimecodeKind::Mtc => self.midi_device.is_some(),
            }
    }

    /// Puts every value in range: the channel at 1 to [`MAX_TIMECODE_CHANNEL`], the freewheel
    /// and lookback times within theirs (not a number: the default), a MIDI device name that
    /// cannot be stored dropped. Returns the fields it changed.
    pub fn repair(&mut self) -> Vec<&'static str> {
        let mut changed = Vec::new();
        if !(1..=MAX_TIMECODE_CHANNEL).contains(&self.channel) {
            self.channel = self.channel.clamp(1, MAX_TIMECODE_CHANNEL);
            changed.push("timecode.channel");
        }
        let fix = |v: &mut f64, max: f64, default: f64| {
            let fixed = if v.is_finite() {
                v.clamp(0.0, max)
            } else {
                default
            };
            let moved = fixed.to_bits() != v.to_bits();
            *v = fixed;
            moved
        };
        if fix(&mut self.freewheel, MAX_FREEWHEEL_SECONDS, 0.25) {
            changed.push("timecode.freewheel");
        }
        if fix(&mut self.lookback, MAX_LOOKBACK_SECONDS, 5.0) {
            changed.push("timecode.lookback");
        }
        if self
            .midi_device
            .as_deref()
            .is_some_and(|n| crate::midi_device_problem(n).is_some())
        {
            self.midi_device = None;
            changed.push("timecode.midi_device");
        }
        changed
    }
}

/// How a timecode trigger's time is written (manual p. 129).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerTimeFormat {
    /// Hours, minutes, seconds and frames: a label at the list's format.
    #[default]
    Timecode,
    /// Hours, minutes, seconds and hundredths of real time since 0:00:00:00.
    RealTime,
}

/// "Timecode trigger" (Triggers tab, manual p. 129): starts the cue when its list's incoming
/// timecode reaches the time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct TimecodeTrigger {
    pub enabled: bool,
    pub format: TriggerTimeFormat,
    /// 0 to 23.
    pub hours: u8,
    /// 0 to 59.
    pub minutes: u8,
    /// 0 to 59.
    pub seconds: u8,
    /// Frames (below 30; a list at fewer frames a second reads its last frame), or hundredths
    /// of a second with [`TriggerTimeFormat::RealTime`] (below 100).
    pub fraction: u8,
}

impl TimecodeTrigger {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn in_range(&self) -> bool {
        let fraction_max = match self.format {
            TriggerTimeFormat::Timecode => 30,
            TriggerTimeFormat::RealTime => 100,
        };
        self.hours < 24 && self.minutes < 60 && self.seconds < 60 && self.fraction < fraction_max
    }

    /// A trigger with a field out of range is switched off and its fields put in range, so it
    /// never fires at a time the file did not mean. Whether it changed anything.
    pub fn repair(&mut self) -> bool {
        if self.in_range() {
            return false;
        }
        self.enabled = false;
        self.hours = self.hours.min(23);
        self.minutes = self.minutes.min(59);
        self.seconds = self.seconds.min(59);
        self.fraction = self.fraction.min(match self.format {
            TriggerTimeFormat::Timecode => 29,
            TriggerTimeFormat::RealTime => 99,
        });
        true
    }

    /// The frame (index at `format`'s labels) the trigger fires on: the label's own, with
    /// frames past the format's last frame of a second read as that last frame and a label
    /// drop-frame skips read as the next one it has; for Real Time, the first frame at or
    /// after the time.
    pub fn frame(&self, format: TimecodeFormat) -> u32 {
        let rate = format.labels();
        let (h, m, s) = (
            u32::from(self.hours),
            u32::from(self.minutes),
            u32::from(self.seconds),
        );
        match self.format {
            TriggerTimeFormat::Timecode => label_frame(
                format,
                self.hours,
                self.minutes,
                self.seconds,
                self.fraction,
            ),
            TriggerTimeFormat::RealTime => {
                let secs = f64::from(h * 3600 + m * 60 + s) + f64::from(self.fraction) / 100.0;
                let frame = (secs * format.real_time_fps() - 1e-6).ceil().max(0.0);
                if frame >= f64::from(rate.max_frame()) {
                    rate.max_frame()
                } else {
                    frame as u32
                }
            }
        }
    }
}

/// The frame index at `format`'s labels of a label read from a stream: frames past the
/// format's last frame of a second read as that last frame, and a label drop-frame skips as
/// the next one it has (a stream of other labels than the list's is still followed).
pub fn label_frame(format: TimecodeFormat, h: u8, m: u8, s: u8, f: u8) -> u32 {
    let rate = format.labels();
    let (h, m, s) = (
        u32::from(h).min(23),
        u32::from(m).min(59),
        u32::from(s).min(59),
    );
    let f = u32::from(f).min(rate.nominal_fps() - 1);
    rate.frame_of(h, m, s, f)
        .or_else(|| rate.frame_of(h, m, s, 2))
        .unwrap_or(rate.max_frame())
}
