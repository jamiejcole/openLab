// SPDX-License-Identifier: GPL-3.0-or-later

//! The words of timecode input (TRG-04): a cue list's Timecode tab, a cue's timecode trigger and
//! the Timecode Status window, as the macOS app has them.

use openlab_core::protocol::TimecodeInputProblem;
use openlab_core::{TimecodeFormat, TimecodeKind, TimecodeStart, TimecodeStop};

// The cue list inspector
pub const LIST_NAME: &str = "Name";
pub const LIST_NUMBER: &str = "Number";
pub const LIST_DURATION: &str = "Duration";
pub const LIST_PRE_WAIT: &str = "Pre-Wait";
pub const LIST_POST_WAIT: &str = "Post-Wait";
pub const LIST_TARGET: &str = "Target";
pub const LIST_NOTES: &str = "Notes";
pub const LIST_COLOUR: &str = "Color";
pub const NO_TRIGGERS: &str = "A cue list has no triggers here.";
pub const TAB: &str = "Timecode";

// The list's Timecode tab
pub const SYNC: &str = "Follow incoming timecode";
pub const SYNC_NOTE: &str =
    "Cues in this list with a timecode trigger start, and move with the code, as it arrives.";
pub const KIND: &str = "Timecode kind";
pub const SOURCE: &str = "Source:";
pub const CHANNEL: &str = "Input channel";
pub const FORMAT: &str = "Format:";
pub const SHOW_STATUS: &str = "Status";
pub const ON_START: &str = "When code starts:";
pub const LOOKBACK: &str = "Seconds looked back";
pub const ON_STOP: &str = "When code stops:";
pub const FREEWHEEL: &str = "Freewheel for:";
pub const SECONDS: &str = "seconds";
pub const STATE: &str = "Timecode state";
pub const NO_SOURCE_ITEM: &str = "None";
pub const PATCH_GONE: &str = "Deleted patch";

pub fn kind(kind: TimecodeKind) -> &'static str {
    match kind {
        TimecodeKind::Mtc => "MTC",
        TimecodeKind::Ltc => "LTC",
    }
}

pub fn channel(n: u16) -> String {
    format!("Channel {n}")
}

pub fn format(format: TimecodeFormat) -> &'static str {
    match format {
        TimecodeFormat::Fps24 => "24 fps (or 23.976)",
        TimecodeFormat::Fps25 => "25 fps (or 24.975)",
        TimecodeFormat::Fps30Df => "30 fps drop frame (or 29.97)",
        TimecodeFormat::Fps30Nd => "30 fps non-drop (or 29.97)",
    }
}

pub fn on_start(start: TimecodeStart) -> &'static str {
    match start {
        TimecodeStart::DoNotStart => "Start a passed cue only if still running",
        TimecodeStart::RecentMinute => "Start cues from the last minute of code",
        TimecodeStart::RecentHour => "Start cues from the last hour of code",
        TimecodeStart::Lookback => "Start cues from the last few seconds of code",
        TimecodeStart::AllEarlier => "Start every cue whose time has passed",
    }
}

pub fn on_stop(stop: TimecodeStop) -> &'static str {
    match stop {
        TimecodeStop::Pause => "Pause the cues timecode started",
        TimecodeStop::Stop => "Stop the cues timecode started",
        TimecodeStop::Nothing => "Leave the cues playing",
    }
}

pub fn freewheel_refused(max: &str) -> String {
    format!("A freewheel time is a number of seconds from 0 to {max}.")
}

pub fn lookback_refused(max: &str) -> String {
    format!("The time looked back is a number of seconds from 0 to {max}.")
}

pub const NOT_SYNCED: &str = "Not in sync";
pub const NO_SOURCE: &str = "Not in sync: no source chosen";
pub const RUNNING: &str = "In sync";
pub const INPUT_OFF: &str = "Input off";

pub fn freewheeling(left: f64) -> String {
    format!("Freewheeling ({left:.2} s left)")
}

pub fn problem(problem: TimecodeInputProblem) -> &'static str {
    match problem {
        TimecodeInputProblem::SourceMissing => "The source is not here or cannot be read",
        TimecodeInputProblem::Unreadable => "No timecode can be read on this input",
        TimecodeInputProblem::Backwards => "The code is running backwards and is not followed",
    }
}

/// The stream's format is not the list's: what arrives and what the list reads.
pub fn mismatch(seen: TimecodeFormat, list: TimecodeFormat) -> String {
    format!(
        "The code arriving is {}; this list reads {}.",
        format(seen),
        format(list)
    )
}

pub const NO_FRAME: &str = "--:--:--:--";
pub const WARNING_MARK: &str = "\u{26a0}\u{fe0e} ";

// A cue's timecode trigger
pub const TRIGGER: &str = "Timecode:";
pub const TRIGGER_ON: &str = "Timecode trigger on";
pub const TRIGGER_TIME: &str = "Trigger time";
pub const TRIGGER_FORMAT: &str = "How the time is written";
pub const TRIGGER_FRAMES: &str = "Frames";
pub const TRIGGER_REAL_TIME: &str = "Real time";
pub const CAPTURE: &str = "Capture";
/// The Capture button's name for screen readers: the MIDI trigger's beside it has its own.
pub const CAPTURE_NAME: &str = "Capture timecode";
pub const TRIGGER_REFUSED: &str =
    "Type a time as hours:minutes:seconds:frames, with frames below the list's frame rate.";
pub const TRIGGER_REFUSED_REAL_TIME: &str = "Type a time as hours:minutes:seconds.hundredths.";

pub fn no_code(list: &str) -> String {
    format!("No timecode is arriving for the list \u{201c}{list}\u{201d} now.")
}

pub fn not_synced(list: &str) -> String {
    format!(
        "The list \u{201c}{list}\u{201d} does not follow timecode: turn it on in the list's Timecode tab."
    )
}

// The Timecode Status window
pub const WINDOW: &str = "Timecode Status";
pub const FLOAT: &str = "Float";
pub const SHOW: &str = "Show";
pub const SHOW_INCOMING: &str = "Show the incoming code large";
pub const SHOW_OUTGOING: &str = "Show the outgoing code large";
pub const INCOMING: &str = "Incoming";
pub const OUTGOING: &str = "Outgoing";
pub const COLUMN_LIST: &str = "List";
pub const COLUMN_CUE: &str = "Cue";
pub const COLUMN_CODE: &str = "Code";
pub const MONITOR: &str = "Timecode";

pub fn ltc_source(patch: &str, channel: u16) -> String {
    format!("{patch}, channel {channel}")
}

/// A row's first line: the list and its workspace.
pub fn list_in(list: &str, workspace: &str) -> String {
    if workspace.is_empty() {
        list.to_owned()
    } else {
        format!("{list} \u{2013} {workspace}")
    }
}

/// The kind and the source of a list in a few words.
pub fn source_line(kind: &str, source: &str) -> String {
    format!("{kind} \u{2013} {source}")
}

/// A state mark's words for a screen reader.
pub const MARK_RUNNING: &str = "running";
pub const MARK_WAITING: &str = "waiting";
pub const MARK_PROBLEM: &str = "problem";

pub fn mark_freewheel(stop: TimecodeStop) -> &'static str {
    match stop {
        TimecodeStop::Pause => "freewheel-pause",
        TimecodeStop::Stop => "freewheel-stop",
        TimecodeStop::Nothing => "freewheel-nothing",
    }
}

// The Warnings list
pub fn warning(list: &str, problem: TimecodeInputProblem) -> String {
    format!(
        "Will not start on timecode: the list \u{201c}{list}\u{201d} says: {}.",
        self::problem(problem)
    )
}
