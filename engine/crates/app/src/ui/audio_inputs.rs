// SPDX-License-Identifier: GPL-3.0-or-later

//! The audio input devices an input patch reads, shared by a Mic cue's I/O tab and the Audio
//! Inputs settings page: how a patch's device is named, which devices a new patch can be made
//! on, and how many channels a Mic cue can take from one.

use openlab_core::protocol::{Request, ResultData};
use openlab_core::{
    InputDevice, InputDeviceEntry, InputPatch, InputPatchId, MAX_INPUT_CHANNEL, MAX_MIC_CHANNELS,
};

use super::window::{Do, View};
use crate::strings;
use crate::strings::settings as words;

/// Asks the engine for the audio inputs once; its pushes keep the list after that.
pub fn ask_devices(view: &mut View<'_>) {
    if view.win.inputs_asked
        || !view.bound
        || view.doc.store.input_devices.is_some()
        || !view.doc.answers(&Request::ListInputDevices)
    {
        return;
    }
    view.win.inputs_asked = true;
    view.out.push(Do::Ask(
        Request::ListInputDevices,
        Box::new(|app, key, answer| {
            let Ok(body) = answer else {
                return;
            };
            if let (Some(ResultData::InputDevices { devices, access }), Some(doc)) =
                (body.data, app.client.doc_mut(key))
            {
                doc.store.input_devices = Some(crate::store::InputDevices { devices, access });
            }
        }),
    ));
}

/// The device of this computer `device` reads now: the listed device of that name, or the
/// system's input; `None` for none, one not listed, or before the engine has listed its inputs.
pub fn listed<'a>(
    device: &InputDevice,
    devices: Option<&'a [InputDeviceEntry]>,
) -> Option<&'a InputDeviceEntry> {
    let devices = devices?;
    match device {
        InputDevice::None => None,
        InputDevice::System => devices.iter().find(|d| d.is_default),
        InputDevice::Named { name } => devices.iter().find(|d| d.name == *name),
    }
}

/// A named device this computer does not list now (only once the engine has listed its inputs).
pub fn is_missing(device: &InputDevice, devices: Option<&[InputDeviceEntry]>) -> bool {
    matches!(device, InputDevice::Named { .. })
        && devices.is_some()
        && listed(device, devices).is_none()
}

/// The device as a pop-up item or a patch's line names it: the system's input with the device
/// it is now, and a named device that is not here marked so.
pub fn title(device: &InputDevice, devices: Option<&[InputDeviceEntry]>) -> String {
    match device {
        InputDevice::None => strings::INPUT_NO_DEVICE.to_owned(),
        InputDevice::System => match devices {
            None => strings::INPUT_SYSTEM.to_owned(),
            Some(devices) => strings::input_system_now(
                devices
                    .iter()
                    .find(|d| d.is_default)
                    .map_or(strings::INPUT_SYSTEM_NONE, |d| d.name.as_str()),
            ),
        },
        InputDevice::Named { name } if is_missing(device, devices) => {
            strings::input_not_connected(name)
        }
        InputDevice::Named { name } => name.clone(),
    }
}

/// The devices a new patch can be made on: the system's input, then each listed device that has
/// inputs (one with none is never offered).
pub fn offered(devices: Option<&[InputDeviceEntry]>) -> Vec<InputDevice> {
    let named = devices
        .unwrap_or_default()
        .iter()
        .filter(|d| d.channels > 0)
        .map(|d| InputDevice::Named {
            name: d.name.clone(),
        });
    std::iter::once(InputDevice::System).chain(named).collect()
}

/// A whole new input patch on `device`, named after it (none: "Input N"), distinct from the
/// patches' names.
pub fn new_patch(device: InputDevice, patches: &[InputPatch]) -> InputPatch {
    let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
    let base = match &device {
        InputDevice::None => strings::input_new_name(patches.len() + 1),
        InputDevice::System => strings::INPUT_SYSTEM.to_owned(),
        InputDevice::Named { name } => name.clone(),
    };
    InputPatch {
        id: InputPatchId(uuid::Uuid::new_v4()),
        name: words::distinct(&base, &names),
        device,
    }
}

/// The inputs the device of `patch` has on this computer now; `None` while not known (no
/// device, not listed, or the engine has not listed its inputs).
pub fn device_inputs(
    patch: Option<&InputPatch>,
    devices: Option<&[InputDeviceEntry]>,
) -> Option<u16> {
    listed(&patch?.device, devices).map(|d| d.channels)
}

/// The channel counts a cue can take from a device with `inputs` inputs (unknown: as many as a
/// Mic cue takes), with the cue's own count kept when it is more (its problem says why).
pub fn channel_counts(inputs: Option<u16>, current: u16) -> Vec<u16> {
    let most = inputs
        .unwrap_or(MAX_MIC_CHANNELS)
        .clamp(1, MAX_MIC_CHANNELS);
    let mut values: Vec<u16> = (1..=most).collect();
    if current > most && current <= MAX_MIC_CHANNELS {
        values.push(current);
    }
    values
}

/// The inputs `channels` channels can start at on a device with `inputs` inputs: only those
/// that leave room for them all (unknown: any input a cue can start at), the cue's own kept.
pub fn first_inputs(inputs: Option<u16>, channels: u16, current: u16) -> Vec<u16> {
    let most = inputs.map_or(MAX_INPUT_CHANNEL, |n| {
        n.saturating_sub(channels.max(1)).saturating_add(1).max(1)
    });
    let mut values: Vec<u16> = (1..=most.min(MAX_INPUT_CHANNEL)).collect();
    if usize::from(current) > values.len() && current <= MAX_INPUT_CHANNEL {
        values.push(current);
    }
    values
}

/// Opens the system's microphone privacy settings.
pub fn open_privacy_settings() {
    let mut command = if cfg!(windows) {
        let mut c = std::process::Command::new("explorer");
        c.arg("ms-settings:privacy-microphone");
        c
    } else {
        let mut c = std::process::Command::new("open");
        c.arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone");
        c
    };
    if let Err(e) = command.spawn() {
        crate::applog::log(&format!(
            "the microphone privacy settings could not be opened: {e}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, channels: u16, is_default: bool) -> InputDeviceEntry {
        InputDeviceEntry {
            name: name.to_owned(),
            channels,
            is_default,
        }
    }

    #[test]
    fn the_channel_menus_stop_at_the_device_and_leave_room() {
        assert_eq!(channel_counts(Some(2), 1), vec![1, 2]);
        assert_eq!(channel_counts(Some(64), 1).len(), 24);
        assert_eq!(channel_counts(None, 1).len(), 24);
        // The cue's own count is kept where the device has fewer.
        assert_eq!(channel_counts(Some(1), 2), vec![1, 2]);
        assert_eq!(first_inputs(Some(8), 2, 1), (1..=7).collect::<Vec<_>>());
        assert_eq!(first_inputs(Some(2), 2, 1), vec![1]);
        assert_eq!(first_inputs(Some(1), 2, 1), vec![1]);
        assert_eq!(first_inputs(Some(2), 1, 5), vec![1, 2, 5]);
        assert_eq!(first_inputs(None, 1, 1).len(), 64);
    }

    #[test]
    fn devices_are_named_and_offered_as_on_the_mac() {
        let devices = [entry("Desk", 2, true), entry("Dead", 0, false)];
        let named = |n: &str| InputDevice::Named { name: n.to_owned() };
        assert_eq!(title(&InputDevice::System, None), "System input");
        assert_eq!(
            title(&InputDevice::System, Some(&devices)),
            "System input: Desk"
        );
        assert_eq!(
            title(&named("Radio"), Some(&devices)),
            "Radio (not connected)"
        );
        assert_eq!(title(&named("Radio"), None), "Radio");
        // A device with no inputs is not offered.
        assert_eq!(
            offered(Some(&devices)),
            vec![InputDevice::System, named("Desk")]
        );
        let first = new_patch(named("Desk"), &[]);
        let second = new_patch(named("Desk"), std::slice::from_ref(&first));
        assert_eq!(first.name, "Desk");
        assert_ne!(second.name, "Desk");
        assert_eq!(new_patch(InputDevice::None, &[]).name, "Input 1");
    }
}
