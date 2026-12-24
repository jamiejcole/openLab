// SPDX-License-Identifier: GPL-3.0-or-later

//! The words of audio and video effects and of blend modes, as the macOS app's.

use openlab_core::{BlendMode, EffectKind, PatchPlace, Unit};

pub const ADD: &str = "Add an Effect";
pub const HELP: &str = "The sound goes through the effects from the top down, before the cue\u{2019}s levels. Drag a row to change the order.";
pub const PICTURE_HELP: &str = "The picture goes through the effects from the top down, before its crop and placement. Drag a row to change the order.";
pub const NONE: &str = "This cue has no effects.";
pub const NONE_TO_FADE: &str = "There are no audio effects to fade.";
pub const NO_PICTURES_TO_FADE: &str = "There are no video effects to fade.";
pub const NO_CONTROLS: &str =
    "This openLab has no controls for this effect. Its settings are kept.";
pub const RESET: &str = "Reset";
pub const RESET_TIP: &str = "Sets every value of this effect back to what a new one has";
pub const TAKE_PICTURES_TIP: &str = "Sets every value here to what the target\u{2019}s has now, or in a relative fade to no change, and switches the effects on. The ticks stay as they are.";
pub const CHOICE_IS_TARGETS: &str = "Set on the target; a fade cannot change it";
pub const SWITCHED_OFF: &str = "switched off, nothing moves";
pub const COLOUR: &str = "Colour";
pub const BLEND: &str = "Blend:";
pub const BLEND_TIP: &str = "How the picture combines with the cues below it on its stage";
pub const OPEN: &str = "Open";
pub const REMOVE: &str = "Take this effect off";
pub const MISSING: &str = "not in this openLab";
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
pub const PASTE_VIDEO_CATEGORY: &str = "Video effects";
pub const PASTE_BLEND: &str = "Blend mode";
pub const PASTE_PROPERTY: &str = "Effects with their settings";

pub fn full(most: usize) -> String {
    format!("This cue has the most effects a cue can hold ({most}).")
}

pub fn output_full(most: usize) -> String {
    format!("This output has the most effects an output can hold ({most}).")
}

// Effects on the outputs of a patch (the patch editor)
pub const NONE_ON_OUTPUT: &str = "No effects.";
pub const ONE_CHANNEL: &str = "1 channel";
pub const TWO_CHANNELS: &str = "2 channels";
pub const LAST_ALONE: &str = "The last output has no next one to go with.";

/// An output of a patch by its number, from 0.
pub fn place(at: PatchPlace) -> String {
    match at {
        PatchPlace::Output { output } => format!("Cue output {}", output + 1),
        PatchPlace::DeviceOutput { device_output } => {
            format!("Device output {}", device_output.saturating_add(1))
        }
    }
}

/// An output and the next, which go through its effects together.
pub fn pair(at: PatchPlace) -> String {
    match at {
        PatchPlace::Output { output } => format!("Cue outputs {} and {}", output + 1, output + 2),
        PatchPlace::DeviceOutput { device_output } => format!(
            "Device outputs {} and {}",
            device_output.saturating_add(1),
            device_output.saturating_add(2)
        ),
    }
}

/// `owner` in the middle of a sentence.
fn within(owner: &str) -> String {
    let mut chars = owner.chars();
    let first = chars.next().map(|c| c.to_lowercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

pub fn of_output(title: &str, owner: &str) -> String {
    format!("{title} of {}", within(owner))
}

pub fn add_to(owner: &str) -> String {
    format!("Add an effect to {}", within(owner))
}

pub fn channels_of(owner: &str) -> String {
    format!("Channels of {}", within(owner))
}

/// The choice that takes the next output, `next` from 1, along.
pub fn two_channels_with(next: usize) -> String {
    format!("{TWO_CHANNELS}, with output {next}")
}

/// Why an output cannot be paired: the next is the first of another pair.
pub fn next_taken(next: usize) -> String {
    format!("Output {next} is already paired with output {}.", next + 1)
}

/// What a pair does to the second output's own effects, and what undoing it does.
pub fn pairing_keeps(second: usize) -> String {
    format!("Output {second}\u{2019}s own effects are kept, but not used then.")
}

pub fn unpairing_returns(second: usize) -> String {
    format!("With 1 channel, output {second} uses its own effects again.")
}

/// The second output of a pair: its channel pop-up, its box with no effects of its own, the line
/// over those it has, and the whole of it.
pub fn with_output(first: usize) -> String {
    format!("With output {first}")
}

pub fn through(first: usize) -> String {
    format!("Uses the effects of output {first}.")
}

pub fn own_unused(first: usize) -> String {
    format!("With output {first}, own ones unused")
}

pub fn own_unused_whole(first: usize) -> String {
    format!(
        "This output goes through the effects of output {first} with it. Its own are kept, but not used until output {first} is set to 1 channel."
    )
}

/// Whose effect a window shows: the patch, then its output.
pub fn output_title(patch: &str, output: &str) -> String {
    format!("{patch} \u{00b7} {output}")
}

pub fn row_on(title: &str) -> String {
    format!("{title} on")
}

pub fn row_edit(title: &str) -> String {
    format!("Open {title}")
}

/// Tells an effect's Reset from the cue toolbar's.
pub fn reset(title: &str) -> String {
    format!("Reset {title}")
}

pub fn row_remove(title: &str) -> String {
    format!("Take {title} off")
}

pub fn window_title(cue: &str, effect: &str) -> String {
    format!("{cue} \u{2013} {effect}")
}

/// The tick of a number a Fade moves.
pub fn fades(name: &str) -> String {
    format!("Fade {name}")
}

/// Under a number out of range: what the Fade uses in its place.
pub fn uses(value: &str) -> String {
    format!("Out of range, so the fade uses {value}.")
}

pub fn blend(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "Normal",
        BlendMode::Darken => "Darken",
        BlendMode::Multiply => "Multiply",
        BlendMode::ColorBurn => "Colour Burn",
        BlendMode::LinearBurn => "Linear Burn",
        BlendMode::Lighten => "Lighten",
        BlendMode::Screen => "Screen",
        BlendMode::ColorDodge => "Colour Dodge",
        BlendMode::Add => "Add",
        BlendMode::Overlay => "Overlay",
        BlendMode::SoftLight => "Soft Light",
        BlendMode::HardLight => "Hard Light",
        BlendMode::VividLight => "Vivid Light",
        BlendMode::LinearLight => "Linear Light",
        BlendMode::PinLight => "Pin Light",
        BlendMode::HardMix => "Hard Mix",
        BlendMode::Difference => "Difference",
        BlendMode::Exclusion => "Exclusion",
        BlendMode::Subtract => "Subtract",
        BlendMode::Divide => "Divide",
        BlendMode::Hue => "Hue",
        BlendMode::Saturation => "Saturation",
        BlendMode::Color => "Colour",
        BlendMode::Luminosity => "Luminosity",
        BlendMode::Invalid => "",
    }
}

/// What a choice's menu calls a value: a word where it has no unit, else the number.
pub fn choice(kind: EffectKind, key: &str, value: f64) -> Option<&'static str> {
    let first = value == 0.0;
    Some(match (kind, key) {
        (EffectKind::Tint, "mode") if first => "Sepia",
        (EffectKind::Tint, "mode") => "Colour",
        (EffectKind::Key, "screen") if first => "Green",
        (EffectKind::Key, "screen") => "Blue",
        (EffectKind::Shutter, "shape") if first => "Rectangle",
        (EffectKind::Shutter, "shape") => "Ellipse",
        (EffectKind::Blur, "shape") if first => "Box",
        (EffectKind::Blur, "shape") if value == 1.0 => "Disc",
        (EffectKind::Blur, "shape") => "Gaussian",
        _ => return None,
    })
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
        EffectKind::Temperature => "Temperature",
        EffectKind::Key => "Green or Blue Key",
        EffectKind::Shutter => "Shutter",
        EffectKind::Blur => "Blur",
        EffectKind::Sharpen => "Sharpen",
        EffectKind::Bloom => "Bloom",
        EffectKind::Shadow => "Drop Shadow",
    }
}

pub fn graph(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Eq => "What the equaliser does to each frequency",
        EffectKind::Compressor => "Level out for level in",
        EffectKind::Delay => "The echoes of a short sound",
        EffectKind::Reverb => "How a short sound dies away",
        // A picture's effect has no graph: the stage shows it.
        _ => "",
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
        Unit::None => "",
        Unit::Degrees => "\u{b0}",
        Unit::Stops => "stops",
        Unit::Kelvin => "K",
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
    use EffectKind::{
        Bloom, Blur, Colour, Compressor, Delay, Eq, Exposure, Gamma, Invert, Key, Reverb, Shadow,
        Sharpen, Shutter, Temperature, Tint,
    };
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
        (Colour, "brightness") => "Brightness",
        (Colour, "contrast") => "Contrast",
        (Colour, "hue") => "Hue",
        (Colour, "saturation") => "Saturation",
        (Exposure, "stops") => "Exposure",
        (Gamma, "power") => "Gamma",
        (Tint, "mode") => "Tint with",
        (Tint, "red") => "Red",
        (Tint, "green") => "Green",
        (Tint, "blue") => "Blue",
        (Tint, "amount") => "Amount",
        (Invert, "min") => "Black becomes",
        (Invert, "max") => "White becomes",
        (Temperature, "kelvin") => "Temperature",
        (Key, "screen") => "Screen",
        (Key, "threshold") => "Reach",
        (Key | Shutter, "softness") => "Edge softness",
        (Key, "spill") => "Spill removal",
        (Shutter | Blur, "shape") => "Shape",
        (Shutter, "left") => "Left",
        (Shutter, "right") => "Right",
        (Shutter, "top") => "Top",
        (Shutter, "bottom") => "Bottom",
        (Blur | Sharpen | Bloom, "radius") => "Radius",
        (Sharpen, "amount") => "Amount",
        (Bloom, "intensity") => "Strength",
        (Shadow, "distance") => "Distance",
        (Shadow, "angle") => "Angle",
        (Shadow, "blur") => "Blur",
        (Shadow, "opacity") => "Opacity",
        _ => return key.to_owned(),
    }
    .to_owned()
}
