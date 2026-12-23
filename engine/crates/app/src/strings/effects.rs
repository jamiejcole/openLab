// SPDX-License-Identifier: GPL-3.0-or-later

//! The words of audio effects, as the macOS app's. The picture kinds have names only: neither app
//! shows them yet.

use openlab_core::{EffectKind, Unit};

pub const ADD: &str = "Add an Effect";
pub const HELP: &str = "The sound goes through the effects from the top down, before the cue\u{2019}s levels. Drag a row to change the order.";
pub const NONE: &str = "This cue has no effects.";
pub const NONE_TO_FADE: &str = "There are no audio effects to fade.";
pub const OPEN: &str = "Open";
pub const REMOVE: &str = "Take this effect off";
pub const MISSING: &str = "not in this openLab, does nothing";
pub const GONE: &str = "no longer on the target";
pub const TAKE: &str = "Take Settings from Target";
pub const TAKE_TIP: &str =
    "Sets every effect here to what the target\u{2019}s has now. The ticks stay as they are.";
pub const WINDOW_ON: &str = "On";
pub const WINDOW_FADES: &str = "Fade to these settings";
pub const VALUE_TIP: &str = "Type a value, or drag up or down.";
pub const UNKNOWN: &str = "Unknown effect";
pub const ROW_FREQ: &str = "Frequency (Hz)";
pub const ROW_GAIN: &str = "Gain (dB)";
pub const ROW_WIDTH: &str = "Sharpness (Q)";
/// The state of a cue that has ended while its effects still sound.
pub const RINGING: &str = "Ringing on";
pub const PASTE_CATEGORY: &str = "Audio effects";
pub const PASTE_PROPERTY: &str = "Effects with their settings";

pub fn full(most: usize) -> String {
    format!("This cue has the most effects a cue can hold ({most}).")
}

pub fn row_on(title: &str) -> String {
    format!("{title} on")
}

pub fn row_edit(title: &str) -> String {
    format!("Open {title}")
}

pub fn row_remove(title: &str) -> String {
    format!("Take {title} off")
}

pub fn window_title(cue: &str, effect: &str) -> String {
    format!("{cue} \u{2013} {effect}")
}

pub fn not_a_number(name: &str) -> String {
    format!("{name}: that is not a number.")
}

pub fn slider(name: &str) -> String {
    format!("{name}, slider")
}

pub fn kind(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Eq => "Equaliser",
        EffectKind::Compressor => "Compressor and Limiter",
        EffectKind::Delay => "Delay",
        EffectKind::Reverb => "Reverb",
        EffectKind::Colour => "Colour",
        EffectKind::Exposure => "Exposure",
        EffectKind::Gamma => "Gamma",
        EffectKind::Tint => "Tint",
        EffectKind::Invert => "Invert",
        EffectKind::Temperature => "Colour Temperature",
        EffectKind::Key => "Colour Key",
        EffectKind::Shutter => "Shutter",
    }
}

pub fn graph(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Eq => "What the equaliser does to each frequency",
        EffectKind::Compressor => "Level out for level in",
        EffectKind::Delay => "The echoes of a short sound",
        EffectKind::Reverb => "How a short sound dies away",
        EffectKind::Colour
        | EffectKind::Exposure
        | EffectKind::Gamma
        | EffectKind::Tint
        | EffectKind::Invert
        | EffectKind::Temperature
        | EffectKind::Key
        | EffectKind::Shutter => "",
    }
}

pub fn unit(unit: Unit) -> &'static str {
    match unit {
        Unit::Hz => "Hz",
        Unit::Db => "dB",
        Unit::DbPerOctave => "dB/oct",
        Unit::Ms => "ms",
        Unit::S => "s",
        Unit::Percent => "%",
        Unit::Ratio => ": 1",
        Unit::Degrees => "\u{b0}",
        Unit::Stops => "EV",
        Unit::Kelvin => "K",
        Unit::None => "",
    }
}

/// An equaliser filter's name over its column and its letters on the curve.
pub fn filter(filter: &str) -> (&'static str, &'static str) {
    match filter {
        "high_pass" => ("Low cut", "LC"),
        "low_shelf" => ("Low shelf", "LS"),
        "band_1" => ("Band 1", "1"),
        "band_2" => ("Band 2", "2"),
        "band_3" => ("Band 3", "3"),
        "band_4" => ("Band 4", "4"),
        "high_shelf" => ("High shelf", "HS"),
        "low_pass" => ("High cut", "HC"),
        _ => ("", ""),
    }
}

/// A parameter's name, as a screen reader says it and as its row shows it.
pub fn param(kind: EffectKind, key: &str) -> String {
    use EffectKind::{Compressor, Delay, Eq, Reverb};
    if let (Eq, Some((name, part))) = (kind, key.split_once('.')) {
        let part = match part {
            "on" => "on",
            "freq" => "frequency",
            "slope" => "slope",
            "gain" => "gain",
            "q" => "sharpness",
            other => other,
        };
        return format!("{} {part}", filter(name).0);
    }
    match (kind, key) {
        (Eq, "output") => "Output level",
        (Compressor, "threshold") => "Threshold",
        (Compressor, "ratio") => "Ratio",
        (Compressor, "attack") => "Attack",
        (Compressor, "release") => "Release",
        (Compressor, "knee") => "Knee",
        (Compressor, "makeup") => "Make-up gain",
        (Compressor, "limiter_on") => "Limiter",
        (Compressor, "ceiling") => "Limiter ceiling",
        (Delay, "time") => "Time",
        (Delay, "feedback") => "Feedback",
        (Delay, "high_cut") => "High cut",
        (Delay, "ping_pong") => "Echoes from side to side",
        (Delay, "mix") => "Mix",
        (Reverb, "size") => "Room size",
        (Reverb, "decay") => "Decay",
        (Reverb, "pre_delay") => "Pre-delay",
        (Reverb, "damping") => "High damping",
        (Reverb, "low_cut") => "Low cut",
        (Reverb, "width") => "Stereo width",
        (Reverb, "mix") => "Mix",
        _ => return key.to_owned(),
    }
    .to_owned()
}
