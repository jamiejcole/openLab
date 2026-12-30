// SPDX-License-Identifier: GPL-3.0-or-later

//! Words for a cue's problems and the engine's warnings, as the macOS app's ProblemText says them
//! (ProblemText.swift:19-232, the strings it looks up). Ids show as the names the operator knows.

use openlab_core::protocol::{
    WireBrokenReason, WireCueState, WireGoIgnored, WirePreviewIgnored, WireProblem, WireResolution,
    WireWarning,
};
use openlab_core::{
    CueId, CueListId, InputPatchId, InputResolution, Medium, MidiPatchId, NetworkPatchId,
    NetworkTextProblem, PatchId, SysExProblem,
};

/// What an id names in a sentence.
#[derive(Clone, Copy, Debug)]
pub enum Item {
    Cue(CueId),
    List(CueListId),
    Patch(PatchId),
    NetworkPatch(NetworkPatchId),
    MidiPatch(MidiPatchId),
    InputPatch(InputPatchId),
    /// An id in the engine's English, whatever it is the id of.
    Any(uuid::Uuid),
}

/// Names an id: a cue as `Cue 3 "Name"`, a patch, list or stage by its name.
pub type Label<'a> = &'a dyn Fn(Item) -> String;

pub const UNKNOWN_ITEM: &str = "an item no longer in the workspace";
pub const CUE_GONE: &str = "A cue no longer in the workspace";

fn fill(template: &str, fields: &[(&str, String)]) -> String {
    let mut out = template.to_owned();
    for (key, value) in fields {
        out = out.replace(&format!("{{{key}}}"), value);
    }
    out
}

fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Of a Fade that moves nothing; `tabs`: those of its tabs that have something to tick.
pub fn nothing_to_fade(tabs: &[&str]) -> String {
    let words = "Nothing is ticked to fade.";
    let named = match tabs {
        [] => return words.to_owned(),
        [one] => (*one).to_owned(),
        [most @ .., last] => format!("{} or {last}", most.join(", ")),
    };
    format!("{words} Tick what it is to change on its {named} tab.")
}

/// What is wrong with a cue and what to do. `kind`: the wire kind of the cue (`timecode`, `fade`,
/// `reset`...), for the problems whose fix is on another tab for it.
pub fn problem(problem: &WireProblem, kind: &str, label: Label) -> String {
    let cue = |id: CueId| label(Item::Cue(id));
    let words: String = match problem {
        WireProblem::NoTarget => "No target is set. Choose a target cue on the Basics tab.".into(),
        WireProblem::TargetMissing { .. } => {
            "Its target no longer exists. Choose a new target on the Basics tab.".into()
        }
        WireProblem::TargetSelf => {
            "A cue cannot target itself. Choose another cue on the Basics tab.".into()
        }
        WireProblem::TargetWrongKind { target } => format!(
            "{} is a kind of cue this cue cannot act on. Choose another target on the Basics tab.",
            cue(*target)
        ),
        WireProblem::NothingToFade => nothing_to_fade(&[]),
        WireProblem::EffectMissing { list, .. } => match list {
            Medium::Sound => {
                "It fades an effect its target no longer has. Untick it on the Audio FX tab.".into()
            }
            Medium::Picture => {
                "It fades a picture effect its target no longer has. Untick it on the Video FX tab."
                    .into()
            }
        },
        WireProblem::PathTooShort => {
            "Its path has fewer than two points. Draw at least two on the Geometry tab, or on the Settings tab of a Network cue.".into()
        }
        WireProblem::NoMedia => "No file is chosen yet. Choose one on the Basics tab.".into(),
        WireProblem::MediaMissing { media } => format!(
            "The file \u{201c}{}\u{201d} cannot be found. Choose it again on the Basics tab, or use Find Missing Files.",
            file_name(media.as_str())
        ),
        WireProblem::MediaUnsupported { media, .. } => format!(
            "openLab cannot play \u{201c}{}\u{201d}. Choose a different file, or convert it first.",
            file_name(media.as_str())
        ),
        WireProblem::PatchMissing { .. } => match kind {
            "timecode" => "Its audio patch was deleted. Choose a patch on the Settings tab.",
            "fade" | "reset" => {
                "The patch it is aimed at was deleted. Choose a patch on the Basics tab."
            }
            _ => "Its audio patch was deleted. Choose a patch on the I/O tab.",
        }
        .into(),
        WireProblem::DeviceUnavailable { patch, resolution } => {
            let patch = label(Item::Patch(*patch));
            match resolution {
                WireResolution::Mapped { device, .. } => format!(
                    "Patch {patch} is still being set up on \u{201c}{device}\u{201d}. If this stays, check Workspace Settings > Audio."
                ),
                WireResolution::Unmapped => format!(
                    "Patch {patch} has no audio device chosen. Choose one in Workspace Settings > Audio."
                ),
                WireResolution::DeviceMissing { device, .. }
                    if device == openlab_core::SYSTEM_OUTPUT =>
                {
                    format!(
                        "This computer has no output device selected, so patch {patch} (on the system output) is silent. Choose an output in the system's sound settings."
                    )
                }
                WireResolution::DeviceMissing { device, .. } => format!(
                    "\u{201c}{device}\u{201d} (patch {patch}) is not connected. Connect it, or choose another device in Workspace Settings > Audio."
                ),
                WireResolution::ChannelsMissing {
                    device,
                    needed,
                    available,
                } => format!(
                    "\u{201c}{device}\u{201d} has {available} outputs but patch {patch} needs {needed}. Choose a device with more outputs in Workspace Settings > Audio."
                ),
                WireResolution::OutputCountMismatch { mapped, outputs } => format!(
                    "Patch {patch} has {outputs} outputs but its device setting covers {mapped}. Choose the device again in Workspace Settings > Audio."
                ),
            }
        }
        WireProblem::NetworkPatchMissing { patch } if patch.0.is_nil() => {
            "No network destination is chosen. Choose one on the Settings tab.".into()
        }
        WireProblem::NetworkPatchMissing { .. } => {
            "Its network destination was deleted. Choose another destination on the Settings tab."
                .into()
        }
        WireProblem::NetworkHostInvalid { patch, .. } => format!(
            "The address of network destination {} cannot be used. Fix it in Workspace Settings > Network.",
            label(Item::NetworkPatch(*patch))
        ),
        WireProblem::NetworkMessageInvalid { .. } => {
            "Its message cannot be sent as written. Check the address and the values on the Settings tab."
                .into()
        }
        WireProblem::NetworkTextInvalid { problem } => match problem {
            NetworkTextProblem::Empty => "It has no message to send. Type one on the Settings tab.",
            NetworkTextProblem::NotAscii => {
                "Its text holds a character that is not plain ASCII, such as an accented letter or a curly quote. Change it on the Settings tab."
            }
            NetworkTextProblem::NotHex => {
                "Its message holds characters that are not hex digits (0 to 9, A to F). Fix it on the Settings tab."
            }
            NetworkTextProblem::OddDigits => {
                "Its message has a byte with one hex digit or split by a space. Each byte is two hex digits."
            }
            NetworkTextProblem::TooLong => "Its message is longer than 8192 bytes.",
        }
        .into(),
        WireProblem::MidiPatchUnset => {
            "No MIDI patch is chosen. Choose one on the Settings tab.".into()
        }
        WireProblem::MidiPatchMissing { .. } => {
            "Its MIDI patch was deleted. Choose another patch on the Settings tab.".into()
        }
        WireProblem::MidiDeviceMissing { patch, device: None } => format!(
            "MIDI patch {} has no output device. Choose one in Workspace Settings > MIDI.",
            label(Item::MidiPatch(*patch))
        ),
        WireProblem::MidiDeviceMissing {
            patch,
            device: Some(device),
        } => format!(
            "The device of MIDI patch {}, {device}, is not connected. Once it is connected, GO sends it.",
            label(Item::MidiPatch(*patch))
        ),
        WireProblem::MidiSysexInvalid { problem } => match problem {
            SysExProblem::Empty => "Its SysEx message is empty. Type its bytes on the Settings tab.",
            SysExProblem::InvalidCharacters => {
                "Its SysEx message holds characters that are not hex digits. Fix it on the Settings tab."
            }
            SysExProblem::OddDigits => {
                "Its SysEx message has a byte with one digit or split by a space. Each byte is two hex digits."
            }
            SysExProblem::StatusByte => {
                "Its SysEx message holds a byte of 80 or above, which a SysEx body cannot carry (leave out F0 and F7)."
            }
            SysExProblem::TooLong => "Its SysEx message is longer than 1024 bytes.",
        }
        .into(),
        WireProblem::NoInputPatch => {
            "No audio input patch is chosen. Choose one on the I/O tab.".into()
        }
        WireProblem::InputPatchMissing { .. } => {
            "Its audio input patch was deleted. Choose another on the I/O tab.".into()
        }
        WireProblem::InputUnavailable { patch, resolution } => {
            let patch = label(Item::InputPatch(*patch));
            match resolution {
                InputResolution::Available { .. } => {
                    format!("Audio input patch {patch} cannot be read now.")
                }
                InputResolution::NoDevice => format!(
                    "Audio input patch {patch} has no input device. Choose one in Workspace Settings > Audio > Audio Inputs."
                ),
                InputResolution::DeviceMissing { device } => format!(
                    "\u{201c}{device}\u{201d} (input patch {patch}) is not connected. Once it is connected, GO plays the cue."
                ),
                InputResolution::PermissionDenied { .. } => {
                    "openLab may not use the microphone or other audio inputs. Allow it in Windows Settings > Privacy & security > Microphone; no restart is needed."
                        .into()
                }
                InputResolution::Unusable { device, reason } => format!(
                    "\u{201c}{device}\u{201d} (input patch {patch}) cannot be used: {reason}."
                ),
            }
        }
        WireProblem::InputChannelsMissing {
            patch,
            needed,
            available,
        } => format!(
            "The cue reads up to input {needed}, but input patch {} has only {available}. Take fewer channels or start at an earlier one on the I/O tab.",
            label(Item::InputPatch(*patch))
        ),
        WireProblem::SlicesUnplayable { .. } => {
            "Its slices and loops cannot be played with this file. Check them on the Timing & Loops tab."
                .into()
        }
        WireProblem::NothingPlays => {
            "Every slice is skipped, so no part of the file plays. Give at least one slice a play count above 0."
                .into()
        }
        WireProblem::ContinueInTimeline => {
            "Nothing follows this cue: the cues in a Timeline group all start together. It still plays. Set Continue to \u{201c}Do not continue\u{201d} on the Basics tab."
                .into()
        }
        WireProblem::ShorterThanCrossfade => {
            "It is shorter than its playlist's crossfade, so it is passed over. Make the cue longer or the crossfade shorter.".into()
        }
        WireProblem::NoNewTarget => {
            "No new target is set: type a cue number in its New Target tab.".into()
        }
        WireProblem::NewTargetMissing { .. } => {
            "Its new target no longer exists. Choose another on the New Target tab.".into()
        }
        WireProblem::NewTargetWrongKind { target } => format!(
            "Its target cannot act on {}. Choose another new target on the New Target tab.",
            cue(*target)
        ),
        WireProblem::NewTargetUnnumbered { target } => format!(
            "Its new target, {}, has no cue number. Give that cue a number, or choose another.",
            cue(*target)
        ),
        WireProblem::NoStage => "No stage is chosen. Choose one on the I/O tab.".into(),
        WireProblem::NoPatch if kind == "mic" => {
            "No output patch is chosen, so the input is not sent anywhere. Choose one on the I/O tab."
                .into()
        }
        WireProblem::NoPatch => {
            "Its file has sound but no output patch is chosen. Choose one on the I/O tab.".into()
        }
        WireProblem::StageMissing { .. } => {
            "Its stage was deleted. Choose another stage on the I/O tab.".into()
        }
        WireProblem::NoChannel => {
            "No output channel is chosen. Choose one on the Settings tab.".into()
        }
        WireProblem::ChannelMissing { patch, channel } => format!(
            "Patch {} has no output channel {channel}. Choose another channel on the Settings tab.",
            label(Item::Patch(*patch))
        ),
        WireProblem::MissingFont { font } => format!(
            "Its font, {font}, is not installed on this computer. Install it, or choose another font on the Text tab; saving the workspace before then makes the cue use the default font."
        ),
        WireProblem::InvalidSize => {
            "The picture its text makes is too large to draw. Make the font smaller, the width narrower or the text shorter on the Text tab."
                .into()
        }
        WireProblem::StartedBroken => {
            "It was started while broken and has been fixed since; it runs normally next time."
                .into()
        }
    };
    words
}

/// Why a cue broke while it played, or was made silent while paused.
pub fn reason(reason: WireBrokenReason, state: WireCueState) -> &'static str {
    match reason {
        WireBrokenReason::VoiceRejected => {
            "openLab could not start its sound. Try the cue again; if it keeps failing, check the output device."
        }
        WireBrokenReason::StreamFailed => {
            "The sound stopped because its file could not be read. Check that the drive is connected, then GO again."
        }
        WireBrokenReason::DeviceLost if state == WireCueState::Paused => {
            "It stopped when its audio device was disconnected, so it cannot be resumed. With the device connected, put the playhead on this cue and GO to play it from the beginning."
        }
        WireBrokenReason::DeviceLost => {
            "Its audio device was disconnected while it played. With the device connected, put the playhead on this cue and GO to play it again."
        }
        WireBrokenReason::DecodeFailed => {
            "The picture stopped because its file could not be read. Try a different copy of the file."
        }
    }
}

/// A cue state in the words the cue list uses, lower case.
fn state_words(state: WireCueState) -> &'static str {
    match state {
        WireCueState::Idle => "idle",
        WireCueState::Loaded => "loaded",
        WireCueState::PreWaiting => "pre-waiting",
        WireCueState::Running => "running",
        WireCueState::PostWaiting => "post-waiting",
        WireCueState::Paused => "paused",
        WireCueState::Fading => "fading",
        WireCueState::Stopping => "stopping",
        WireCueState::Broken => "broken",
    }
}

/// A cue skipped because the patch its audition goes to cannot play.
pub fn audition_patch_unusable(patch: &str) -> String {
    format!(
        "Not auditioned, and not played in the show instead: the audition output \u{201c}{patch}\u{201d} cannot be used. Check that its device is connected, or choose another in Workspace Settings > Audition."
    )
}

/// While always audition is on: a patch auditions go to cannot play.
fn audition_patch_away(patch: &str) -> String {
    format!(
        "The audition output \u{201c}{patch}\u{201d} cannot be used now, so what is auditioned there is skipped. Check that its device is connected, or choose another in Workspace Settings > Audition."
    )
}

/// The text for a notice about a cue list or cart that starts itself, which names no cue.
fn list_notice(code: &str) -> Option<&'static str> {
    Some(match code {
        "wall_clock_missed" => {
            "The time of day set for a cue list or cart passed without starting it."
        }
        "list_trigger_clash" => {
            "The MIDI trigger of a cue list or cart is also a MIDI control of this workspace, which wins."
        }
        _ => return None,
    })
}

/// The text for a notice's code, or `None` for a code only the binary knows.
fn notice_text(code: &str) -> Option<&'static str> {
    Some(match code {
        "audio_track_missing" => {
            "The audio track chosen for it is not in its file; the file\u{2019}s first track plays."
        }
        "underrun" => {
            "The disk could not keep up, so it went silent for a moment and plays on late from there."
        }
        "disk_behind" => {
            "Disk reads are falling behind: cues playing from disk may drop out or play late."
        }
        "network_input_off" => {
            "OSC input is off in Output Overrides. Turn it on again if remotes or other programs run this show."
        }
        "always_audition" => {
            "Always audition is on: GO and Preview in this app try cues on the audition outputs. Turn it off before a performance in the Tools menu on the computer that runs the show."
        }
        "audition_in_show" => "It is playing in the show, so the audition left it as it is.",
        "audition_output_unusable" => {
            "Not auditioned, and not played in the show instead: its audition output cannot be used. Check Workspace Settings > Audition."
        }
        "audition_output_missing" => {
            "An audition output cannot be used now, so what is auditioned there is skipped. Choose another in Workspace Settings > Audition."
        }
        "audition_failed" => "Its audition did not start or ended early. The show was not touched.",
        "audition_overloaded" => {
            "Its audition was ended: the graphics card cannot keep up with the show and its picture beside it. The show was not touched. You can audition it again."
        }
        "wall_clock_missed" => {
            "Its time-of-day trigger did not start it, and it is not started late. Start it yourself if it is still wanted."
        }
        "midi_send_failed" => {
            "Its MIDI message could not be sent: the device refused it or is gone."
        }
        "wall_clock_unknown" => {
            "The computer's local time cannot be read: time-of-day triggers are off until it can."
        }
        "move_delayed" => {
            "Its audio file could not be read in time to move it to its patch\u{2019}s new audio device. It plays on where it was; the move is tried again."
        }
        "network_send_failed" => {
            "Its message was not sent. Check the destination in Workspace Settings > Network and that the network is connected."
        }
        "damaged_media" => {
            "A media file is damaged: it plays with gaps or ends early. Replace it with a good copy."
        }
        "preload_over_budget" => {
            "A media file is too large to hold in memory, so it plays from the disk. This is normal for long files."
        }
        "preload_failed" => {
            "A media file could not be loaded into memory, so it plays from the disk. If it drops out, copy it to the computer\u{2019}s own drive."
        }
        "effects_late" => {
            "Its audio effects were not ready when it started, so it began without them; they come in as soon as they are."
        }
        "effects_over_budget" => {
            "There was no room for all of its audio effects. Use fewer effects at once, or a longer buffer on the audio device."
        }
        "effects_failed" => {
            "Its audio effects could not be made ready, so it plays without them. Start it again to try once more."
        }
        "effect_fault" => {
            "Its audio effects failed while it played, so it played on without them. Start it again to have them back."
        }
        "audio_fault" => "openLab\u{2019}s audio processing had a fault.",
        "realtime_allocation" => {
            "openLab found an internal fault in its audio processing. Playback continues. After the show, send the log to the developers."
        }
        "media_volume_not_responding" => {
            "A drive holding media files is not answering. Changes to its files are not noticed until it does. Check its connection."
        }
        "media_watch_stopped" => {
            "Media files are not being checked for changes right now. A missing file shows only when its cue plays. Check the drive, or restart openLab when the show allows."
        }
        "patch_no_device" => {
            "An output patch has no audio device chosen, so the cues routed to it cannot play. Choose one in Workspace Settings > Audio."
        }
        "mixer_patches_exhausted" => {
            "More output patches are playing than openLab can play at once, so one is silent. Remove patches no cue uses."
        }
        "input_lost" => {
            "It stopped because its audio input could not be read. Once the input is back, GO plays it from the beginning."
        }
        "device_list_stuck" => {
            "openLab cannot read the list of audio devices, so a device being plugged in or removed is not noticed. Restart openLab when the show allows."
        }
        "recovery_untitled" => "It was restored as an untitled workspace. Save it to keep it.",
        "recovery_other_copies" => {
            "Autosaves from other copies of this workspace exist. File > Recover Autosaves lists them."
        }
        "recovery_unusable" => {
            "An autosave could not be used and was skipped. The workspace opened as last saved."
        }
        "video_clock_lost" => {
            "Its display stopped giving the video clock, so the cue follows the audio clock from there. It plays on."
        }
        "video_decode_failed" => {
            "Its picture could not be decoded, so the cue stopped. Try a different copy of the file."
        }
        "video_effects_failed" => {
            "Its blend mode and video effects are not all drawn, so it plays without what is missing."
        }
        "video_effects_off" => {
            "Blend modes and video effects are off because the video output failed, so it plays without its own. Restart openLab when the show allows."
        }
        "video_effects_overloaded" => {
            "The graphics card cannot keep up, so it plays without some or all of its video effects until it is started again."
        }
        "video_effects_unavailable" => {
            "The video output on this computer cannot draw blend modes and video effects, so it plays without its own."
        }
        // The engine's sentence under it says what opened, which template was not used and why.
        "template_unavailable" => {
            "Put the default template back, or choose another in File > Saved Templates > Organize Templates."
        }
        "undo_left_out" => {
            "Part of that undo or redo was left out, as somebody else has changed or used the same things since."
        }
        // The engine's sentence under each names the sender.
        "osc_edit_in_show_mode" => {
            "A remote asked to change cues over OSC. Show Mode kept them as they are."
        }
        "osc_left_show_mode" => {
            "A remote turned Show Mode off over OSC, so the cues can be changed again."
        }
        "video_unplayable" => "openLab cannot show this file. Try a different copy of it.",
        _ => return None,
    })
}

/// The text for a notice about the effects on an output of `patch`: what happened and what can be
/// done; the engine's line under it names the output.
fn output_effects_text(code: &str, patch: &str) -> Option<String> {
    Some(match code {
        "effects_over_budget" => format!(
            "There is no room for all the effects on the outputs of patch \u{201c}{patch}\u{201d}. Take some effects off, or give the audio device a longer buffer."
        ),
        "effects_failed" => format!(
            "Effects on an output of patch \u{201c}{patch}\u{201d} could not be made ready. Untick one there and tick it again to try once more."
        ),
        "effect_fault" => format!(
            "Effects on an output of patch \u{201c}{patch}\u{201d} failed and were taken out; the sound goes on without them. Untick one there and tick it again to have them back."
        ),
        _ => return None,
    })
}

/// Whether a notice is about the effects on an output of a patch, not a cue's own: the engine
/// keeps it in force while it is so.
pub fn is_of_output_effects(warning: &WireWarning) -> bool {
    matches!(warning, WireWarning::Notice { code, cue: None, patch: Some(_), .. }
        if output_effects_text(code, "").is_some())
}

/// Notice codes whose engine text names what ours cannot (a file, a drive, a patch, a
/// destination and the system's reason, when a cue was due): shown as a second line under ours.
const DETAIL_NOTICES: [&str; 20] = [
    "effect_fault",
    "effects_over_budget",
    "effects_failed",
    "damaged_media",
    "preload_over_budget",
    "preload_failed",
    "media_volume_not_responding",
    "media_watch_stopped",
    "audio_fault",
    "patch_no_device",
    "mixer_patches_exhausted",
    "network_send_failed",
    "template_unavailable",
    "audition_failed",
    "always_audition",
    "audition_output_missing",
    "wall_clock_missed",
    "network_input_off",
    "osc_edit_in_show_mode",
    "osc_left_show_mode",
];

/// Straight double quotes made curly, in pairs.
fn curly_quotes(text: &str) -> String {
    let mut opening = true;
    text.chars()
        .map(|c| {
            if c == '"' {
                let out = if opening { '\u{201c}' } else { '\u{201d}' };
                opening = !opening;
                out
            } else {
                c
            }
        })
        .collect()
}

/// The engine's own words as a sentence, its quotes curly.
pub(super) fn engine_sentence(text: &str) -> String {
    sentence(text, true)
}

/// The engine's English as a sentence of the list: a first word in lower case capitalised, and a
/// full stop.
fn sentence(text: &str, quotes: bool) -> String {
    let mut out = text.trim().to_owned();
    if out.is_empty() {
        return out;
    }
    if quotes {
        out = curly_quotes(&out);
    }
    let word: String = out
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, ':' | ',' | ';'))
        .collect();
    if !word.is_empty() && word.chars().all(|c| c.is_alphabetic() && c.is_lowercase()) {
        let mut chars = out.chars();
        if let Some(first) = chars.next() {
            out = first.to_uppercase().chain(chars).collect();
        }
    }
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// A refusal's reason as the engine states it, less its lead-in and the id it names the cue by.
pub fn refusal(message: &str) -> String {
    let mut text = message;
    for lead in ["cue values are invalid: ", "values are invalid: "] {
        text = text.strip_prefix(lead).unwrap_or(text);
    }
    let text = naming_ids(text, &|_| "\0".to_owned()).replace("\0: ", "");
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
    sentence(&(first.unwrap_or_default() + chars.as_str()), true)
}

/// `text` with every id in it (8-4-4-4-12 hex) replaced by what `label` names it.
fn naming_ids(text: &str, label: Label) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if let Some(id) = text
            .get(i..i + 36)
            .and_then(|s| uuid::Uuid::try_parse(s).ok())
            && bytes.get(i + 8) == Some(&b'-')
        {
            out.push_str(&label(Item::Any(id)));
            i += 36;
            continue;
        }
        let Some(c) = text[i..].chars().next() else {
            break;
        };
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// The engine's own sentence of a notice that names what ours cannot, for the line under ours,
/// less the system's error number; `None` for any other warning.
pub fn named_detail(warning: &WireWarning) -> Option<String> {
    let WireWarning::Notice {
        code, message, cue, ..
    } = warning
    else {
        return None;
    };
    // A notice about a list that starts itself names it in the engine's words alone.
    let of_list = cue.is_none() && list_notice(code).is_some();
    if !(of_list || DETAIL_NOTICES.contains(&code.as_str())) || message.is_empty() {
        return None;
    }
    let mut text = message.clone();
    while let Some(start) = text.find("(os error") {
        let Some(len) = text[start..].find(')') else {
            break;
        };
        let from = text[..start].trim_end().len();
        text.replace_range(from..start + len + 1, "");
    }
    Some(sentence(&text, true))
}

/// A warning in one sentence, the cue it is about named in it.
pub fn warning(warning: &WireWarning, label: Label) -> String {
    words(warning, label, false)
}

/// A warning under its cue's title: the sentence without the cue named in it.
pub fn warning_detail(warning: &WireWarning, label: Label) -> String {
    words(warning, label, true)
}

/// A warning's sentence; `detail` leaves out the cue it is about (the row's title names it).
fn words(warning: &WireWarning, label: Label, detail: bool) -> String {
    let cue = |id: CueId| label(Item::Cue(id));
    // (the whole sentence, the sentence under the cue's title)
    let pick = |whole: String, under: String| if detail { under } else { whole };
    match warning {
        WireWarning::UnknownList { .. } => {
            "A message named a cue list that is not in this workspace, so nothing happened.".into()
        }
        WireWarning::UnknownCue { .. } => pick(
            "A message named a cue that is not in this workspace, so nothing happened.".into(),
            "It is not in this workspace, so nothing happened.".into(),
        ),
        WireWarning::NotInList { list, cue: id } => {
            let list = label(Item::List(*list));
            pick(
                format!("{} is not in the cue list {list}, so nothing was started.", cue(*id)),
                format!("It is not in the cue list {list}, so nothing was started."),
            )
        }
        WireWarning::NumberNotFound { list, number } => format!(
            "{} has no cue numbered {number}, so nothing happened.",
            label(Item::List(*list))
        ),
        WireWarning::CueBroken { cue: id } => pick(
            format!("{} has a problem and was not started. Fix the problem, then GO again.", cue(*id)),
            "It has a problem, so it was not started. Fix the problem, then GO again.".into(),
        ),
        WireWarning::TriggerIgnored { cue: id, state } => pick(
            format!(
                "A trigger did nothing: {} was already {}.",
                cue(*id),
                state_words(*state)
            ),
            format!("A trigger did nothing: it was already {}.", state_words(*state)),
        ),
        WireWarning::LoadIgnored { cue: id } => pick(
            format!(
                "{} could not be loaded, so it is not standing by. Check its problems in the Warnings list.",
                cue(*id)
            ),
            "It could not be loaded, so it is not standing by. Check its problems in the Warnings list."
                .into(),
        ),
        WireWarning::LateStart { cue: id, late_ms } => pick(
            format!("{} started {late_ms} ms late.", cue(*id)),
            format!("Started {late_ms} ms late."),
        ),
        WireWarning::ChainLimit { cue: id, limit } => pick(
            format!(
                "A chain of cues was stopped at {} after {limit} steps. Check whether cues start each other in a loop.",
                cue(*id)
            ),
            format!(
                "A chain of cues was stopped here after {limit} steps. Check whether cues start each other in a loop."
            ),
        ),
        WireWarning::NoTarget { cue: id } => pick(
            format!("{} has no target. Choose one on its Basics tab.", cue(*id)),
            "It has no target. Choose one on its Basics tab.".into(),
        ),
        WireWarning::TargetMissing { cue: id, .. } => pick(
            format!("{}: its target no longer exists.", cue(*id)),
            "Its target no longer exists.".into(),
        ),
        WireWarning::TargetWrongKind { cue: id, target } => pick(
            format!(
                "{}: its target {} is a kind of cue it cannot act on.",
                cue(*id),
                cue(*target)
            ),
            format!("Its target {} is a kind of cue it cannot act on.", cue(*target)),
        ),
        WireWarning::TargetNotRunning { cue: id, target } => pick(
            format!("{}: its target {} is not running.", cue(*id), cue(*target)),
            format!("Its target {} is not running.", cue(*target)),
        ),
        WireWarning::PreviewIgnored { cue: id, reason } => {
            let c = cue(*id);
            match reason {
                WirePreviewIgnored::AlreadyPreviewing => format!("{c} is already being previewed."),
                WirePreviewIgnored::NotAudio => {
                    format!("{c} is not an audio, video or text cue or a group, so it cannot be previewed.")
                }
                WirePreviewIgnored::Disarmed => {
                    format!("{c} is disarmed, so it cannot be previewed. Arm it to preview it.")
                }
                WirePreviewIgnored::NothingToPreview => {
                    format!("{c} has no armed audio, video or text cue to preview.")
                }
            }
        }
        WireWarning::PreviewFailed { cue: id, reason } => {
            let c = cue(*id);
            match reason {
                WireBrokenReason::DeviceLost => {
                    format!("Preview of {c} failed: the audio device was lost. Reconnect it, then try again.")
                }
                WireBrokenReason::StreamFailed => {
                    format!("Preview of {c} failed: its file could not be read.")
                }
                WireBrokenReason::DecodeFailed => {
                    format!("Preview of {c} failed: its picture could not be shown.")
                }
                WireBrokenReason::VoiceRejected => {
                    format!("Preview of {c} failed: openLab could not start its sound.")
                }
            }
        }
        WireWarning::DevampIgnored { cue: id } => pick(
            format!("A Devamp did not apply to {}, so it was ignored.", cue(*id)),
            "A Devamp did not apply to it, so it was ignored.".into(),
        ),
        WireWarning::GoIgnored { list, reason } => {
            let list = label(Item::List(*list));
            match reason {
                WireGoIgnored::ChainLimit => {
                    format!("GO on {list} was ignored: a chain of cues was too long.")
                }
                WireGoIgnored::DoubleGo => {
                    format!("GO on {list} was ignored: it came too soon after the last GO.")
                }
                WireGoIgnored::NoCue => {
                    format!("GO on {list} was ignored: there is no cue to start.")
                }
                WireGoIgnored::UnknownList => {
                    "GO did nothing: that cue list is not in this workspace.".into()
                }
            }
        }
        WireWarning::Notice {
            code,
            message,
            cue: id,
            patch,
            ..
        } => {
            if let ("audition_output_unusable", Some(patch)) = (code.as_str(), patch) {
                return audition_patch_unusable(&label(Item::Patch(*patch)));
            }
            if let ("audition_output_missing", Some(patch)) = (code.as_str(), patch) {
                return audition_patch_away(&label(Item::Patch(*patch)));
            }
            if let (None, Some(patch)) = (id, patch) {
                let named = label(Item::Patch(*patch));
                if let Some(text) = output_effects_text(code, &named) {
                    return text;
                }
            }
            let of_list = id.is_none().then(|| list_notice(code)).flatten();
            if let Some(text) = of_list.or_else(|| notice_text(code)) {
                return text.to_owned();
            }
            // A notice only the binary knows: its own (English) message beats an opaque code.
            if message.is_empty() {
                return "This warning has no description in this version of openLab. Check the log for details."
                    .to_owned();
            }
            if code == "load_repair" {
                let mut text = message.clone();
                if let Some(id) = id {
                    let prefix = format!("{id}: ");
                    if let Some(rest) = text.strip_prefix(&prefix) {
                        text = rest.to_owned();
                    }
                }
                return sentence(&naming_ids(&curly_quotes(&text), label), false);
            }
            message.clone()
        }
    }
}

/// A device notice's words under its device's name, by the notice's code (`count`: the dropouts
/// so far).
pub fn device_detail(code: &str, count: u64) -> String {
    match code {
        "device_lost" => "Disconnected. Cues routed to it cannot play until it is connected again. Any that were playing stopped and show paused: once it is back, put the playhead on one and GO to play it from the beginning.".into(),
        "patch_device_missing" => "Not connected, so the cues routed to it cannot play. Connect it, or choose another device for its patch in Workspace Settings > Audio.".into(),
        "device_unrecoverable" => "Failed and cannot recover. Restart openLab when the show allows, to hear it again.".into(),
        "device_stalled" => "Has stopped responding. If it stays silent, it is treated as disconnected.".into(),
        "audio_dropouts" => fill(
            "Its sound is dropping out: {count} short gaps so far. This goes once it has played ten seconds without one.",
            &[("count", count.to_string())],
        ),
        "outputs_dropped" => "Has fewer outputs than this show uses, so some are not heard. Check its patches in Workspace Settings > Audio.".into(),
        "patch_device_unusable" => "Listed, but openLab cannot use it, so the cues routed to it cannot play. Workspace Settings > Audio says why.".into(),
        "input_missing" => "This audio input is not connected, so the Mic cues reading it cannot play. Connect it, or choose another device for its input patch in Workspace Settings > Audio > Audio Inputs.".into(),
        "microphone_denied" => "openLab may not use audio inputs, so Mic cues cannot play. Allow openLab in Windows Settings > Privacy & security > Microphone; GO then plays them with no restart.".into(),
        "input_unusable" => "Listed, but openLab cannot read it at the show\u{2019}s sample rate, so the Mic cues reading it cannot play.".into(),
        "input_lost" => "This audio input was lost while Mic cues read it: they stopped and show paused. Once it is back, GO plays them from the beginning.".into(),
        _ => "Has a problem. Workspace Settings > Audio says more.".into(),
    }
}

pub const DEVICE_ROW_TITLE: &str = "Audio device";

pub fn device_title(device: &str) -> String {
    format!("{DEVICE_ROW_TITLE} \u{201c}{device}\u{201d}")
}

pub fn patch_beyond(patch: &str) -> String {
    format!(
        "Has fewer outputs than patch \u{201c}{patch}\u{201d} routes to. That routing is kept with the show and is not heard here; see the patch in Workspace Settings > Audio."
    )
}

pub const SYSTEM_OUTPUT_NONE_TITLE: &str = "System output (no device)";
pub const SYSTEM_OUTPUT_NONE: &str = "This computer has no output device selected, so the cues on patches set to the system output cannot play. Choose an output in the system's sound settings, or another device for those patches in Workspace Settings > Audio.";
pub const UNTITLED_PATCH: &str = "Untitled patch";

pub fn refused(times: usize) -> String {
    if times == 1 {
        "It was asked to start while it had a problem, so it did not play. Fix the problem first."
            .to_owned()
    } else {
        format!(
            "It was asked to start {times} times while it had a problem, so it did not play. Fix the problem first."
        )
    }
}

pub fn repeated(text: &str, times: usize) -> String {
    format!("{text} ({times} times)")
}

pub fn stage_title(name: &str) -> String {
    format!("Output \u{201c}{name}\u{201d}")
}

pub fn mask_title(name: &str) -> String {
    format!("Mask of stage {name}")
}

pub const STAGE_NO_DISPLAY: &str = "Shown on no display";
pub const STAGE_DISPLAY_MISSING: &str = "Its display is not connected";
pub const STAGE_FAILED: &str = "Cannot be shown";

/// A cue named in a sentence: `Cue 3 "Name"`, `Cue 3`, or `Cue "Name"`; `kind` calls a cue with
/// neither.
pub fn cue_label(number: Option<&str>, name: Option<&str>, kind: &str) -> String {
    match (
        number.filter(|n| !n.is_empty()),
        name.filter(|n| !n.is_empty()),
    ) {
        (Some(n), Some(t)) => format!("Cue {n} \u{201c}{t}\u{201d}"),
        (Some(n), None) => format!("Cue {n}"),
        (None, Some(t)) => format!("Cue \u{201c}{t}\u{201d}"),
        (None, None) => format!("{kind} cue"),
    }
}
