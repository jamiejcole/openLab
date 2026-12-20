// SPDX-License-Identifier: GPL-3.0-or-later

//! Test support: virtual audio input devices. A test plugs and pulls them, sets microphone
//! access, makes an open fail, and feeds each open device's input callback by hand, a block at a
//! time in step with the offline render, so what a Mic cue plays is exact. Never touches a real
//! input device.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use openlab_audio::{
    DeviceError, DeviceInfo, HostError, InputHost, InputReporter, LTC_LEVEL, LtcSignal, MicAccess,
    OpenErrorKind,
};

use super::{InputLayer, Opened, Survey};
use crate::control::devices::WallClock;

#[derive(Default)]
struct State {
    /// Plugged devices: name and input channels, in list order.
    devices: Vec<(String, u16)>,
    default: Option<String>,
    access: Option<MicAccess>,
    /// The next opens of a device fail so.
    fail: BTreeMap<String, OpenErrorKind>,
    /// Open devices' callbacks, and where their errors go.
    open: BTreeMap<String, (InputHost, InputReporter)>,
    opens: u64,
    /// Added to the start instant: the clock the supervisor reads.
    elapsed: Duration,
    /// Devices whose open stream [`VirtualInputs::feed`] fills with a steady level (plugged
    /// through the protocol's `input_plug`).
    fed: BTreeMap<String, f32>,
    /// Channels (device, 1-based input) of fed devices that carry LTC instead of the level,
    /// and the gain that brings its peak to the level asked.
    ltc: BTreeMap<(String, u16), (LtcSignal, f32)>,
    /// Blocks [`VirtualInputs::feed`] reuses: the device's, and one channel's code.
    scratch: Vec<f32>,
    code: Vec<f32>,
    /// Devices the next surveys leave out though they stay plugged, and for how many surveys.
    hidden: BTreeMap<String, u32>,
    /// The next surveys fail to read the list.
    failing_surveys: u32,
}

/// Virtual input devices, shared by the test and the engine's input thread.
#[derive(Clone)]
pub struct VirtualInputs {
    state: Arc<Mutex<State>>,
    rescan: Arc<AtomicU64>,
    start: Instant,
}

impl Default for VirtualInputs {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            rescan: Arc::default(),
            start: Instant::now(),
        }
    }
}

impl std::fmt::Debug for VirtualInputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VirtualInputs")
    }
}

impl VirtualInputs {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let out = f(&mut s);
        drop(s);
        self.rescan.fetch_add(1, Ordering::Relaxed);
        out
    }

    /// The clock the input supervisor reads: it moves only by [`Self::advance`].
    pub(crate) fn clock(&self) -> WallClock {
        let state = Arc::clone(&self.state);
        let start = self.start;
        Arc::new(move || start + state.lock().unwrap_or_else(PoisonError::into_inner).elapsed)
    }

    pub(crate) fn rescan(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.rescan)
    }

    /// Plugs in device `name` with `channels` inputs (the first plugged is the default).
    pub fn plug(&self, name: &str, channels: u16) {
        self.with(|s| {
            s.devices.retain(|(n, _)| n != name);
            s.devices.push((name.to_owned(), channels));
            s.default.get_or_insert_with(|| name.to_owned());
        });
    }

    /// Pulls device `name` out: it leaves the list, and its open stream reports it lost.
    pub fn unplug(&self, name: &str) {
        self.with(|s| {
            s.devices.retain(|(n, _)| n != name);
            if s.default.as_deref() == Some(name) {
                s.default = s.devices.first().map(|(n, _)| n.clone());
            }
            if let Some((_, reporter)) = s.open.get(name) {
                reporter.report(HostError::Lost);
            }
        });
    }

    /// The system's microphone access as the next survey reads it.
    pub fn set_access(&self, access: MicAccess) {
        self.with(|s| s.access = Some(access));
    }

    /// The next opens of `name` fail with `kind` (`None`: they succeed again).
    pub fn fail_opens(&self, name: &str, kind: Option<OpenErrorKind>) {
        self.with(|s| match kind {
            Some(k) => {
                s.fail.insert(name.to_owned(), k);
            }
            None => {
                s.fail.remove(name);
            }
        });
    }

    /// Plugs in device `name` as [`Self::plug`] does, and has [`Self::feed`] give each of its
    /// inputs `level` while it is open.
    pub fn plug_fed(&self, name: &str, channels: u16, level: f32) {
        self.plug(name, channels);
        self.with(|s| {
            s.fed.insert(name.to_owned(), level);
        });
    }

    /// Unplugs `name` as [`Self::unplug`] does and stops feeding it.
    pub fn unplug_fed(&self, name: &str) {
        self.unplug(name);
        self.with(|s| {
            s.fed.remove(name);
            s.ltc.retain(|(n, _), _| n != name);
        });
    }

    /// Input `channel` (1-based) of `name`, a device plugged by [`Self::plug_fed`], carries
    /// `ltc` (its signal and peak level) in place of the level from the next [`Self::feed`];
    /// `None`: the level again. `false` (nothing changed) if no such device or channel.
    pub fn feed_ltc(&self, name: &str, channel: u16, ltc: Option<(LtcSignal, f32)>) -> bool {
        self.with(|s| {
            let plugged = s.devices.iter().any(|(n, c)| n == name && channel <= *c);
            if !plugged || !s.fed.contains_key(name) || channel == 0 {
                return false;
            }
            let key = (name.to_owned(), channel);
            match ltc {
                Some((signal, level)) => {
                    s.ltc.insert(key, (signal, level / LTC_LEVEL));
                }
                None => {
                    s.ltc.remove(&key);
                }
            }
            true
        })
    }

    /// Runs the input callback of every open device plugged by [`Self::plug_fed`] once with
    /// `frames` frames of its level (or its channels' LTC), as such a device would deliver them
    /// during that much device time. LTC moves on with device time whether or not its device
    /// is open.
    pub fn feed(&self, frames: usize) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let s = &mut *guard;
        let fed: Vec<(String, f32)> = s.fed.iter().map(|(n, l)| (n.clone(), *l)).collect();
        for (name, level) in fed {
            let Some(channels) = s.devices.iter().find(|(n, _)| *n == name).map(|(_, c)| *c) else {
                continue;
            };
            let width = usize::from(channels);
            s.scratch.clear();
            s.scratch.resize(frames.saturating_mul(width), level);
            for ((device, channel), (signal, gain)) in &mut s.ltc {
                if *device != name {
                    continue;
                }
                s.code.clear();
                s.code.resize(frames, 0.0);
                let n = signal.read(&mut s.code);
                let at = usize::from(*channel).saturating_sub(1);
                let frames_out = s.scratch.chunks_exact_mut(width);
                for (frame, code) in frames_out.zip(s.code.iter().take(n)) {
                    if let Some(x) = frame.get_mut(at) {
                        *x = code * *gain;
                    }
                }
            }
            if let Some((host, _)) = s.open.get_mut(&name) {
                host.write(&s.scratch);
            }
        }
    }

    /// The devices listed now, by name.
    pub fn listed(&self) -> Vec<String> {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.devices.iter().map(|(n, _)| n.clone()).collect()
    }

    /// The next `surveys` surveys leave `name` out of the list (a host busy reconfiguring it),
    /// though it stays plugged and its stream calls back.
    pub fn hide_from_surveys(&self, name: &str, surveys: u32) {
        self.with(|s| {
            s.hidden.insert(name.to_owned(), surveys);
        });
    }

    /// The next `surveys` surveys cannot read the device list.
    pub fn fail_surveys(&self, surveys: u32) {
        self.with(|s| s.failing_surveys = surveys);
    }

    /// Moves the supervisor's clock on.
    pub fn advance(&self, by: Duration) {
        self.with(|s| s.elapsed += by);
    }

    /// Runs `name`'s input callback once with `block` (interleaved, its channels wide), as the
    /// device would. `false` if it is not open.
    pub fn write(&self, name: &str, block: &[f32]) -> bool {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match s.open.get_mut(name) {
            Some((host, _)) => {
                host.write(block);
                true
            }
            None => false,
        }
    }

    /// Whether `name` is open now.
    pub fn is_open(&self, name: &str) -> bool {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.open.contains_key(name)
    }

    /// Opens made so far.
    pub fn opens(&self) -> u64 {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.opens
    }
}

impl InputLayer for VirtualInputs {
    fn survey(&mut self) -> Survey {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let access = s.access.unwrap_or(MicAccess::Granted);
        if s.failing_surveys > 0 {
            s.failing_surveys -= 1;
            return Survey {
                devices: Err(DeviceError {
                    kind: OpenErrorKind::Backend,
                    message: "the virtual inputs could not be listed".into(),
                }),
                default: None,
                access,
            };
        }
        let hidden: Vec<String> = s.hidden.keys().cloned().collect();
        for name in &hidden {
            if let Some(n) = s.hidden.get_mut(name) {
                *n = n.saturating_sub(1);
            }
        }
        s.hidden.retain(|_, n| *n > 0);
        let devices = s
            .devices
            .iter()
            .filter(|(name, _)| !hidden.contains(name))
            .map(|(name, channels)| DeviceInfo {
                id: format!("virtual-input:{name}"),
                name: name.clone(),
                is_default: s.default.as_deref() == Some(name),
                configs: vec![openlab_audio::ConfigRange {
                    channels: *channels,
                    min_rate: 8_000,
                    max_rate: 192_000,
                    format: openlab_audio::SampleFormat::F32,
                    buffer: openlab_audio::BufferRange::Unknown,
                }],
            })
            .collect();
        Survey {
            devices: Ok(devices),
            default: s.default.clone(),
            access,
        }
    }

    fn open(&mut self, device: &DeviceInfo, _rate: u32) -> Result<Opened, DeviceError> {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.opens += 1;
        if let Some(kind) = s.fail.get(&device.name).cloned() {
            return Err(DeviceError {
                kind,
                message: "the virtual input refused to open".into(),
            });
        }
        let Some(channels) = s
            .devices
            .iter()
            .find(|(n, _)| *n == device.name)
            .map(|(_, c)| *c)
        else {
            return Err(DeviceError {
                kind: OpenErrorKind::NotFound,
                message: "no such virtual input".into(),
            });
        };
        let (host, taps) = InputHost::new(channels);
        let reporter = taps.reporter();
        s.open.insert(device.name.clone(), (host, reporter));
        Ok(Opened { taps, channels })
    }

    fn close(&mut self, name: &str) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.open.remove(name);
    }
}
