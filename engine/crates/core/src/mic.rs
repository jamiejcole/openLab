// SPDX-License-Identifier: GPL-3.0-or-later

//! Live audio input (CT-02, AUD-20; QLab 5 manual pp. 105-108, 186-188): the workspace's audio
//! input patches, each naming the input device it reads, and what the engine reports about one
//! on this machine. The Mic cue itself is [`crate::CueKind::Mic`].

use serde::{Deserialize, Serialize};

use crate::model::InputPatchId;

/// Most audio input patches a workspace holds.
pub const MAX_INPUT_PATCHES: usize = 256;
/// Most input channels one Mic cue takes (QLab 5 manual p. 186).
pub const MAX_MIC_CHANNELS: u16 = 24;
/// Highest input channel a Mic cue can start at (1-based): the most input channels openLab
/// reads from one device.
pub const MAX_INPUT_CHANNEL: u16 = 64;
/// Longest input device name stored, bytes.
pub const MAX_INPUT_DEVICE_NAME: usize = 255;
/// The name a patch on the system's input shows for its device.
pub const SYSTEM_INPUT: &str = "System Input";

/// Most input devices a device list carries.
pub const MAX_INPUT_DEVICES: usize = 64;

/// An input device this machine lists, as `list_input_devices` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDeviceEntry {
    pub name: String,
    /// Input channels openLab can read from it (at most [`MAX_INPUT_CHANNEL`]).
    pub channels: u16,
    /// The system's input device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}

/// Whether this process may use the microphone and other audio inputs (macOS privacy).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MicrophoneAccess {
    /// Allowed (or the system does not ask).
    #[default]
    Granted,
    /// Not asked yet: the first input opened asks.
    Undetermined,
    /// Refused: Mic cues are broken until it is allowed in the system's privacy settings.
    Denied,
}

/// An audio input patch: the input device Mic cues on it read (QLab 5 manual p. 105). Its
/// channels are the device's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputPatch {
    pub id: InputPatchId,
    pub name: String,
    pub device: InputDevice,
}

/// The device an input patch reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputDevice {
    /// None chosen: Mic cues on the patch are broken.
    #[default]
    None,
    /// Whatever the system's input device is when the input is opened.
    System,
    /// The device the system lists by this name.
    Named { name: String },
}

impl InputDevice {
    /// The device name this resolves to: a named device's, or (for the system input)
    /// `system`, the name of the system's input device now.
    pub fn resolve<'a>(&'a self, system: Option<&'a str>) -> Option<&'a str> {
        match self {
            Self::None => None,
            Self::System => system,
            Self::Named { name } => Some(name),
        }
    }
}

/// Why an input device name cannot be stored, or `None`.
pub fn input_device_problem(device: &InputDevice) -> Option<&'static str> {
    let InputDevice::Named { name } = device else {
        return None;
    };
    if name.is_empty() {
        Some("an input device name is not empty")
    } else if name.len() > MAX_INPUT_DEVICE_NAME {
        Some("an input device name is at most 255 bytes")
    } else if name.chars().any(char::is_control) {
        Some("an input device name has no control characters")
    } else {
        None
    }
}

/// What the engine finds for an input patch on this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputResolution {
    /// Its device is open with `channels` inputs at the rate its cues play at.
    Available { device: String, channels: u16 },
    /// No device chosen, or the system has no input device.
    NoDevice,
    /// The device is not connected (or not listed).
    DeviceMissing { device: String },
    /// The system does not let openLab read audio inputs (macOS microphone access, Windows
    /// microphone privacy setting).
    PermissionDenied { device: String },
    /// Listed but it cannot be opened, or not at the rate its cues play at (`reason` says why).
    Unusable { device: String, reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_are_checked_and_resolved() {
        let named = |n: &str| InputDevice::Named { name: n.to_owned() };
        assert_eq!(input_device_problem(&InputDevice::System), None);
        assert!(input_device_problem(&named("")).is_some());
        assert!(input_device_problem(&named("a\nb")).is_some());
        assert!(input_device_problem(&named(&"x".repeat(256))).is_some());
        assert_eq!(input_device_problem(&named("USB Mic")), None);
        assert_eq!(
            InputDevice::System.resolve(Some("Built-in")),
            Some("Built-in")
        );
        assert_eq!(InputDevice::System.resolve(None), None);
        assert_eq!(InputDevice::None.resolve(Some("Built-in")), None);
        assert_eq!(named("A").resolve(Some("B")), Some("A"));
    }
}
