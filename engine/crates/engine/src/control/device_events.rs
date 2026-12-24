// SPDX-License-Identifier: GPL-3.0-or-later

//! The audio device as the control thread follows it: its worker's answers and events, an
//! outage and its recovery in every doc, the device list, and the device warnings.

use openlab_audio::{CommandKind, VoiceId};
use openlab_core::protocol::{
    DeviceEntry, ErrorBody, ErrorCode, LogLevel, RuntimeChange, WireWarning,
};
use openlab_core::{
    BrokenReason, CueId, CueState, DeviceInfo, Input, MAX_BUFFER_FRAMES, MIN_BUFFER_FRAMES,
    PatchId, PatchResolution, RunId, SYSTEM_OUTPUT, SampleTime, is_audition_run,
};

use super::devices::{Device, DeviceAnswer, DeviceEvent, ListedDevice, OutputKey};
use super::outputs::Output;
use super::transport::Scope;
use super::voices::Effects;
use super::{Backend, Control, DocCx, Engine, device_notice, notice};

impl Control {
    pub(super) fn poll_device(&mut self) {
        self.aim_primary();
        for key in 0..self.eng.outputs.len() {
            let events = match self.eng.outputs.get_mut(key).map(|o| &mut o.backend) {
                Some(Backend::Device(d)) => d.poll(),
                _ => continue,
            };
            self.device_events(key, events);
        }
    }

    /// A device thread's answer for output `key`. The device list, read by the primary's list
    /// thread, is every device's: each follows it (hot-plug, loss by leaving the list).
    pub(super) fn device_answer(&mut self, key: OutputKey, answer: DeviceAnswer) {
        let list = match &answer {
            DeviceAnswer::Listed(list) if key == 0 => Some(list.clone()),
            _ => None,
        };
        let events = match self.eng.outputs.get_mut(key).map(|o| &mut o.backend) {
            Some(Backend::Device(d)) => d.answer(answer),
            _ => return,
        };
        self.device_events(key, events);
        let Some(list) = list else { return };
        for other in 1..self.eng.outputs.len() {
            let events = match self.eng.outputs.get_mut(other).map(|o| &mut o.backend) {
                Some(Backend::Device(d)) => d.answer(DeviceAnswer::Listed(list.clone())),
                _ => continue,
            };
            self.device_events(other, events);
        }
    }

    /// The device policy for output `key`: a loss stops the cues on that device in every doc,
    /// and a return makes them playable again; the other devices play on.
    fn device_events(&mut self, key: OutputKey, events: Vec<DeviceEvent>) {
        if events.is_empty() {
            return;
        }
        let name = self
            .eng
            .outputs
            .get(key)
            .map(|o| o.name.clone())
            .unwrap_or_default();
        for event in events {
            // The master clock follows the devices before anything is dated.
            self.eng.outputs.follow_clock();
            match event {
                DeviceEvent::Lost { why } => self.device_lost(key, &name, &why),
                DeviceEvent::Restored => {
                    // It plays: no reason it could not be used holds any more.
                    self.eng.unusable.remove(&name);
                    self.eng.drop_held_meters(key);
                    self.device_restored(&name, "is back");
                    self.refit(key);
                    self.eng.check_buffer(key);
                }
                DeviceEvent::Opened => {
                    // A primary started with no device has a mixer as wide as openLab allows:
                    // its patches are as wide as the device it found.
                    if key == 0
                        && let Some(channels) = self
                            .eng
                            .outputs
                            .get(0)
                            .and_then(|o| o.backend.device())
                            .map(|d| usize::from(d.info().channels))
                    {
                        self.eng.patches.set_width(0, channels);
                    }
                    self.eng.unusable.remove(&name);
                    self.device_restored(&name, "opened");
                    self.refit(key);
                    self.eng.check_buffer(key);
                }
                DeviceEvent::Reconfigured => {
                    self.eng.unusable.remove(&name);
                    self.follow_block();
                    self.refit(key);
                    let frames = self.eng.outputs.get(key).and_then(Output::block);
                    self.eng.log_device(
                        LogLevel::Info,
                        match frames {
                            Some(b) => {
                                format!("audio device \"{name}\" reopened with {b}-frame buffers")
                            }
                            None => format!("audio device \"{name}\" reopened"),
                        },
                    );
                    self.eng.check_buffer(key);
                }
                // Patches resolve against the devices that play, so a change in the list changes
                // them only through a loss or a reopen; resolving again is cheap. A device a
                // patch maps to may have come.
                DeviceEvent::ListChanged => {
                    // A device for a primary that never played, before another output takes it.
                    self.aim_primary();
                    // A device that left the list is missing, whatever kept it from playing
                    // before: it is reported as not connected.
                    if !self.eng.unusable.is_empty() {
                        let listed = self.eng.device_list();
                        self.eng
                            .unusable
                            .retain(|n, _| listed.iter().any(|d| &d.name == n));
                    }
                    self.eng.outputs_dirty = true;
                    self.each_doc(|cx| {
                        let now = cx.now();
                        for input in cx.sync_patches(false) {
                            cx.feed(input, now);
                        }
                    });
                }
                DeviceEvent::OpenFailed {
                    attempt,
                    error,
                    retry_in,
                } => {
                    // A listed device that never played: its patches say why it cannot be used.
                    // One the list lacks is not connected, which says enough.
                    let never = self
                        .eng
                        .outputs
                        .get(key)
                        .and_then(|o| o.backend.device())
                        .is_some_and(|d| !d.has_opened());
                    if never && self.eng.device_list().iter().any(|d| d.name == name) {
                        self.eng
                            .unusable
                            .insert(name.clone(), format!("it could not be opened ({error})"));
                        // A cue waiting to move there stops, as on a lost device.
                        self.each_doc(|cx| {
                            cx.doc.warnings_dirty = true;
                            let now = cx.now();
                            for input in cx.follow_devices(now) {
                                cx.feed(input, now);
                            }
                        });
                    }
                    self.eng.log_device(
                        LogLevel::Warn,
                        format!(
                            "audio device \"{name}\": reopen attempt {attempt} failed ({error}); \
                         next in {:.2} s",
                            retry_in.as_secs_f64()
                        ),
                    );
                }
                DeviceEvent::Warn(message) => self.eng.log_device(LogLevel::Warn, message),
                DeviceEvent::Stalled { ms, log } => {
                    if let Some(earlier) = log {
                        let more = if earlier > 0 {
                            format!(" ({earlier} more stall(s) since the last notice)")
                        } else {
                            String::new()
                        };
                        self.eng.log_device(
                            LogLevel::Warn,
                            format!(
                                "audio device \"{name}\": no audio callback for {ms} ms; the \
                                 device is treated as lost if it stays silent{more}"
                            ),
                        );
                    }
                    self.mark_warnings_dirty();
                }
                DeviceEvent::StallCleared { log } => {
                    if log {
                        self.eng.log_device(
                            LogLevel::Info,
                            format!("audio device \"{name}\": audio callbacks resumed"),
                        );
                    }
                    self.mark_warnings_dirty();
                }
                DeviceEvent::Unrecoverable { why } => {
                    self.eng.log_device(
                        LogLevel::Error,
                        format!("audio device \"{name}\": {why}: restart openLab to play sound"),
                    );
                    self.mark_warnings_dirty();
                }
                DeviceEvent::Unstuck => {
                    self.eng.log_device(
                        LogLevel::Info,
                        format!("audio device \"{name}\": the device thread answers again"),
                    );
                    self.mark_warnings_dirty();
                }
                DeviceEvent::ListStuck => {
                    self.eng.log_device(
                        LogLevel::Error,
                        "reading the output device list does not finish: hot-plug is not \
                         followed until it does"
                            .to_owned(),
                    );
                    self.mark_warnings_dirty();
                }
            }
        }
        self.eng.outputs.follow_clock();
    }

    /// Output `key`'s device went away (as QLab 5): every doc's cues on it stop at once
    /// ([`DocCx::device_lost`]); the loss is logged once, and each doc's clients get a
    /// `device_lost` notice with its own count. The other devices play on; only when no device
    /// plays any more is everything scheduled before the loss cancelled too.
    fn device_lost(&mut self, key: OutputKey, name: &str, why: &str) {
        self.eng.refresh_playable();
        let last = self.eng.playable.is_empty();
        self.eng.cut_output_chains(key);
        let mut failed = Vec::with_capacity(self.docs.len());
        self.each_doc(|cx| failed.push(cx.device_lost(key, name, last)));
        let total: usize = failed.iter().sum();
        let text = |n: usize| {
            format!(
                "audio device \"{name}\" lost ({why}): {n} cue(s) playing on it stopped; \
                 they start again from the beginning with GO once the device is back"
            )
        };
        self.eng.log_device(LogLevel::Error, text(total));
        let mut counts = failed.into_iter();
        self.each_doc(|cx| {
            let n = counts.next().unwrap_or(0);
            cx.runtime(vec![RuntimeChange::Warning {
                warning: device_notice("device_lost", text(n), name),
            }]);
        });
    }

    /// A device opened, or its stream was reopened: patches resolve against it again (cues
    /// that failed with `device_lost`, and idle cues on it, become playable) in every doc.
    fn device_restored(&mut self, name: &str, what: &str) {
        self.eng.refresh_playable();
        self.follow_block();
        self.each_doc(|cx| {
            let now = cx.now();
            for input in cx.sync_patches(false) {
                cx.feed(input, now);
            }
        });
        self.eng
            .log_device(LogLevel::Info, format!("audio device \"{name}\" {what}"));
        self.mark_warnings_dirty();
    }

    /// The engine started with no device ([`super::devices::start_waiting`]) and its primary has
    /// not opened yet: it is aimed at a listed device, as a start would choose one (the device
    /// chosen in machine settings, else the system's output, else the first listed), among those
    /// that can run at the show's rate and are not open as another output. A target still
    /// listed is kept; one gone from the list is replaced when another can be used.
    pub(super) fn aim_primary(&mut self) {
        // Every tick: nothing is looked at, or allocated, once the primary has opened.
        if !self.eng.no_device_yet() {
            return;
        }
        let rate = self.eng.rate.get();
        let others: Vec<String> = self
            .eng
            .outputs
            .iter()
            .filter(|(key, _)| *key != 0)
            .map(|(_, o)| o.name.clone())
            .collect();
        let chosen = self.eng.config.machine.output_device.clone();
        let Some(Backend::Device(d)) = self.eng.outputs.get(0).map(|o| &o.backend) else {
            return;
        };
        let listed = d.listed();
        let at_rate = |l: &&ListedDevice| {
            l.configs
                .iter()
                .any(|c| (c.min_rate..=c.max_rate).contains(&rate))
        };
        let usable = |l: &&ListedDevice| at_rate(l) && !others.contains(&l.name);
        if let Some(target) = d.target()
            && listed.iter().filter(usable).any(|l| l.id == target)
        {
            return;
        }
        let wrong_rate: Vec<String> = listed
            .iter()
            // A device whose formats could not be read yet is not known to be at another rate.
            .filter(|l| !l.configs.is_empty() && !at_rate(l))
            .map(|l| l.name.clone())
            .collect();
        let pick = chosen
            .as_deref()
            .and_then(|n| listed.iter().filter(usable).find(|l| l.name == n))
            .or_else(|| listed.iter().filter(usable).find(|l| l.is_default))
            .or_else(|| listed.iter().find(usable))
            .map(|l| (l.id.clone(), l.name.clone()));
        for name in wrong_rate {
            self.output_warning(
                &name,
                format!(
                    "audio device \"{name}\" cannot be the main output: it cannot play at {rate} \
                     Hz, the rate openLab started at with no device; restart openLab with a \
                     device connected to choose another rate"
                ),
            );
        }
        let Some((id, name)) = pick else { return };
        let buffer = self.eng.config.machine.buffer_frames_for(&name);
        let Some(primary) = self.eng.outputs.get_mut(0) else {
            return;
        };
        let Backend::Device(d) = &mut primary.backend else {
            return;
        };
        if d.aim(&id, &name, buffer) && primary.name != name {
            primary.name.clone_from(&name);
            self.eng.log_device(
                LogLevel::Info,
                format!("audio device \"{name}\" is connected: opening it as the main output"),
            );
        }
    }

    /// Opens, as outputs of their own, the listed devices patch mappings name that are not
    /// open yet (after a mapping or list change). A device opens on its own thread without
    /// holding up the loop; its patches resolve `device_missing` until it plays. It runs at the
    /// primary's rate when it can, else at a rate of its own, with as many outputs as it has (at
    /// most 64): its mixer is built for it. A device that offers no rate openLab can play is not
    /// opened (warned once), and its patches stay `device_missing`. Only a device-backed engine
    /// with an output mixer configured opens further devices.
    pub(super) fn open_outputs(&mut self) {
        if !std::mem::take(&mut self.eng.outputs_dirty) {
            return;
        }
        let mut before: Vec<String> = self.eng.unusable.keys().cloned().collect();
        self.open_wanted_outputs();
        // A device found unusable now: a cue waiting to move there stops, as on a lost device.
        let mut after: Vec<String> = self.eng.unusable.keys().cloned().collect();
        before.sort();
        after.sort();
        if after.iter().any(|n| !before.contains(n)) {
            self.each_doc(|cx| {
                let now = cx.now();
                for input in cx.follow_devices(now) {
                    cx.feed(input, now);
                }
            });
        }
    }

    fn open_wanted_outputs(&mut self) {
        let Some(mixer_config) = self.eng.config.output_mixer else {
            return;
        };
        let Backend::Device(primary) = &self.eng.outputs.primary().backend else {
            return;
        };
        let listed = primary.listed().to_vec();
        let system = self.eng.system_output();
        let mut wanted: Vec<String> = Vec::new();
        for doc in &self.docs {
            let ws = doc.model.ws();
            for patch in &ws.patches {
                if let Some(name) = self
                    .eng
                    .config
                    .machine
                    .patch_entry(ws.id, patch.id)
                    .and_then(|m| m.device_for(system.as_deref()))
                    && !wanted.iter().any(|w| w == name)
                {
                    wanted.push(name.to_owned());
                }
            }
        }
        self.park_outputs(&wanted);
        wanted.retain(|name| self.eng.outputs.by_name(name).is_none());
        for name in wanted {
            let Some(device) = listed.iter().find(|d| d.name == name) else {
                // Not here: its patches are `device_missing`; a list change tries again.
                continue;
            };
            // Tried again: a reason from an earlier try no longer holds unless it is found again.
            self.eng.unusable.remove(&name);
            let primary_rate = mixer_config.sample_rate;
            let (rate, channels) = match openlab_audio::choose_output(&device.configs, primary_rate)
            {
                Ok(chosen) => chosen,
                Err(e) => {
                    let why = match e {
                        openlab_audio::NegotiateError::SampleRate { .. } => {
                            "it offers no sample rate openLab can play at (8 to 384 kHz)"
                        }
                        _ => "it offers no output format openLab can play",
                    };
                    self.output_warning(
                        &name,
                        format!(
                            "audio device \"{name}\" cannot be used: {why}: the patches mapped \
                             to it cannot play"
                        ),
                    );
                    self.eng.unusable.insert(name.clone(), why.to_owned());
                    continue;
                }
            };
            if self.eng.outputs.len() >= super::outputs::MAX_OUTPUTS {
                self.output_warning(
                    &name,
                    format!(
                        "audio device \"{name}\" was not opened: {} devices are open, the most \
                         openLab plays on at once",
                        super::outputs::MAX_OUTPUTS
                    ),
                );
                self.eng.unusable.insert(
                    name.clone(),
                    format!(
                        "{} devices are open, the most openLab plays on at once",
                        super::outputs::MAX_OUTPUTS
                    ),
                );
                continue;
            }
            let config = openlab_audio::MixerConfig {
                sample_rate: rate,
                output_channels: usize::from(channels),
                ..mixer_config
            };
            let (ctl, mixer) = match openlab_audio::Mixer::new(config) {
                Ok(m) => m,
                Err(e) => {
                    self.output_warning(
                        &name,
                        format!("audio device \"{name}\" was not opened: {e}"),
                    );
                    self.eng.unusable.insert(name.clone(), e.to_string());
                    continue;
                }
            };
            let request = openlab_audio::OpenRequest {
                device_id: Some(device.id.clone()),
                buffer_frames: Some(self.eng.config.machine.buffer_frames_for(&name)),
            };
            let key = self.eng.outputs.next_key();
            let inbox = self.eng.inbox.clone();
            let Some(spawned) = self
                .eng
                .outputs
                .primary()
                .backend
                .device()
                .and_then(|p| p.start_another(mixer, request, inbox, key))
            else {
                return;
            };
            match spawned {
                Ok(d) => {
                    let output = Output {
                        name: name.clone(),
                        mixer: ctl,
                        backend: Backend::Device(Box::new(d)),
                    };
                    if let Some(key) = self.eng.outputs.add(output) {
                        self.eng.patches.set_width(key, usize::from(channels));
                        self.eng.size_meters();
                        let at = if rate == primary_rate {
                            String::new()
                        } else {
                            format!(
                                " at {rate} Hz (it cannot play at the primary device's \
                                 {primary_rate} Hz)"
                            )
                        };
                        self.eng.log_device(
                            LogLevel::Info,
                            format!(
                                "opening audio device \"{name}\"{at} with {channels} outputs for \
                                 the patches mapped to it"
                            ),
                        );
                    }
                }
                Err(e) => {
                    self.output_warning(
                        &name,
                        format!("audio device \"{name}\" was not opened: {e}"),
                    );
                    self.eng.unusable.insert(name.clone(), e.to_string());
                }
            }
        }
    }

    /// `set_buffer_size` (AUD-21): device `device`'s buffer size on this machine, 16 to 1024
    /// frames. Validated first (nothing changes on a refusal), stored and saved; a device the
    /// engine plays on reopens at once at that size, the others untouched.
    pub(super) fn set_buffer_size(&mut self, device: &str, frames: u32) -> Result<(), ErrorBody> {
        if !(MIN_BUFFER_FRAMES..=MAX_BUFFER_FRAMES).contains(&frames) {
            return Err(ErrorBody::new(
                ErrorCode::BadRequest,
                format!(
                    "a buffer size of {frames} frames is outside {MIN_BUFFER_FRAMES} to \
                     {MAX_BUFFER_FRAMES}"
                ),
            ));
        }
        if !self.eng.device_list().iter().any(|d| d.name == device) {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                format!("no output device named \"{device}\""),
            ));
        }
        self.eng.require_saveable()?;
        self.eng
            .config
            .machine
            .set_buffer_frames(device, frames)
            .map_err(|why| ErrorBody::new(ErrorCode::BadRequest, why))?;
        self.eng.save_machine();
        self.eng.log_device(
            LogLevel::Info,
            format!("audio device \"{device}\": buffer size set to {frames} frames"),
        );
        if let Some(key) = self.eng.outputs.by_name(device)
            && let Some(Backend::Device(d)) = self.eng.outputs.get_mut(key).map(|o| &mut o.backend)
        {
            let events = d.set_buffer(frames);
            // It does not play until it is back: the master clock follows.
            self.eng.outputs.follow_clock();
            self.device_events(key, events);
        }
        Ok(())
    }

    /// An open device no patch of any open doc maps to any more is parked (closed: not
    /// watched, not reported lost) once no voice plays on it; one a patch maps to again
    /// opens again. A device still holding a voice is looked at again next tick. A device that
    /// is away has no voice that can still sound (they were stopped when it was lost and their
    /// stops wait in its mixer): it is parked at once and those voices are settled as ended.
    fn park_outputs(&mut self, wanted: &[String]) {
        let mut changed = false;
        let mut settle = Vec::new();
        for key in 1..self.eng.outputs.len() {
            let has_voices = self.eng.outputs.has_voices(key);
            let Some(o) = self.eng.outputs.get_mut(key) else {
                continue;
            };
            let Backend::Device(d) = &mut o.backend else {
                continue;
            };
            let want = wanted.contains(&o.name);
            if want && d.is_parked() {
                d.unpark();
                changed = true;
            } else if !want && !d.is_parked() {
                let away = d.is_down();
                if has_voices && !away {
                    self.eng.outputs_dirty = true;
                } else {
                    d.park();
                    changed = true;
                    if has_voices {
                        settle.push(key);
                    }
                    let name = o.name.clone();
                    self.eng.cut_output_chains(key);
                    self.eng.log_device(
                        LogLevel::Info,
                        format!("audio device \"{name}\" closed: no patch plays on it"),
                    );
                }
            }
        }
        for key in settle {
            self.each_doc(|cx| {
                let at = cx.eng.rendered();
                let voices = cx.eng.outputs.on_output(key, cx.doc.voices.playing_ids());
                let mut fx = Effects::default();
                for voice in voices {
                    let model = &cx.doc.model;
                    let held = |cue, run| model.holds_run(cue, run);
                    cx.doc.voices.lost(voice, at, &held, &mut fx);
                }
                let of_auditions = (cx.eng.outputs).on_output(key, cx.doc.auditions.playing_ids());
                for voice in of_auditions {
                    let model = &cx.doc.model;
                    let held = |cue, run| model.holds_run(cue, run);
                    cx.doc.auditions.lost(voice, at, &held, &mut fx);
                }
                let now = cx.now();
                cx.follow(fx, now);
            });
            self.eng.outputs.forget_output(key);
        }
        if changed {
            self.eng.outputs.follow_clock();
            self.eng.refresh_playable();
            self.mark_warnings_dirty();
        }
    }

    /// A device that could not be opened as an output: logged once per device.
    fn output_warning(&mut self, name: &str, message: String) {
        if self.eng.output_warned.insert(name.to_owned()) {
            self.eng.log_device(LogLevel::Warn, message);
        }
    }

    /// The lookahead and `now` follow the largest buffer of the devices that play, so every
    /// deadline is still committed before the callback that renders it on each of them
    /// (commands already sent keep their samples). `now` never goes back. Every doc's cue
    /// engine takes the new lookahead before the engine's block changes (seams note (b)); if
    /// one cannot, they all keep the old one.
    fn follow_block(&mut self) {
        // In frames of the master clock: a device at another rate has blocks as long in time.
        let master = self.eng.rate.get();
        let Some(b) = self
            .eng
            .outputs
            .iter()
            .filter(|(key, o)| *key == 0 || o.is_up())
            .filter_map(|(_, o)| {
                o.block()
                    .map(|b| master_block(b, o.mixer.sample_rate(), master))
            })
            .max()
            .filter(|&b| b > 0 && b != self.eng.block)
        else {
            return;
        };
        let old = self.eng.block;
        let mut failed = None;
        for doc in &mut self.docs {
            if let Err(e) = doc.model.set_lookahead(b) {
                failed = Some(e);
                break;
            }
        }
        match failed {
            None => {
                self.eng.now_floor = self.eng.now();
                self.eng.log_device(
                    LogLevel::Info,
                    format!("audio devices: scheduling {b} frames ahead (was {old})"),
                );
                self.eng.block = b;
                self.eng.inputs.table.set_block(b);
            }
            Some(e) => {
                for doc in &mut self.docs {
                    // The old lookahead was accepted before: this cannot fail.
                    let _ = doc.model.set_lookahead(old);
                }
                self.eng.log_device(
                    LogLevel::Warn,
                    format!("audio devices: {e}; commands may land late"),
                );
            }
        }
    }
}

impl DocCx<'_> {
    /// This doc's part of the loss of output `key`'s device `name` (as QLab 5;
    /// [`Control::device_lost`]): the patches on it are reported missing (loaded cues on them
    /// unload, starts are refused as broken, idle cues show broken), every audio run with a
    /// voice on it, or whose patch is on it, ends at once with `ActionFailed { device_lost }`
    /// (hard stop, no fade; the voice and its stream are released, auto-follow never fires;
    /// a voice of such a cue the engine no longer owns is stopped on whichever device it
    /// plays), and every voice the doc has in that device's mixer is stopped, so nothing
    /// sounds, or resumes, when the device returns. When it was the `last` device that
    /// played, every audio run fails and every other active run stops too
    /// (`Input::DeviceLost`): nothing scheduled before the loss may fire after it. Returns the
    /// runs stopped.
    fn device_lost(&mut self, key: OutputKey, name: &str, last: bool) -> usize {
        let now = self.now();
        for input in self.sync_patches(false) {
            self.feed(input, now);
        }
        let mut runs = {
            let outputs = &self.eng.outputs;
            let on_device = |cue: CueId| last || self.cue_on_device(cue, name);
            self.doc.voices.on_device_where(|voice, cue, playing| {
                if playing {
                    outputs.output_of(voice) == key
                } else {
                    on_device(cue)
                }
            })
        };
        // Audio runs with no voice yet or any more (pre-wait, post-wait, paused) on the device
        // too: nothing scheduled before the outage may start by itself after it. They end as
        // device_lost breaks.
        for (cue, state) in self.doc.model.engine().cue_states() {
            if matches!(
                state,
                CueState::PreWaiting
                    | CueState::Running
                    | CueState::Paused
                    | CueState::PostWaiting
                    | CueState::Fading
                    | CueState::Stopping
            ) && let Some(run) = self.doc.model.engine().run_of(cue)
                && self.cue_patch(cue).is_some()
                && (last || self.cue_on_device(cue, name))
                && !runs.contains(&(cue, run))
            {
                runs.push((cue, run));
            }
        }
        runs.sort();
        let failed = runs.len();
        let stood = self.doc.voices.progress(self.eng.rendered());
        // A mark cleared since the last report pass leaves no old time for a new loss to show.
        let engine = self.doc.model.engine();
        self.doc
            .lost_progress
            .retain(|(cue, ..)| engine.is_lost(*cue));
        for (cue, run) in runs {
            self.feed(
                Input::ActionFailed {
                    cue,
                    run,
                    reason: BrokenReason::DeviceLost,
                },
                now,
            );
            // The end of its sound the engine no longer owns (`fail_on_unplayable`), when it
            // plays on another device than the lost one: the cue was moved here from there.
            self.silence_orphans(Scope::Cue(cue), now);
        }
        // What still rang there of cues that had ended goes with it.
        let outputs = &self.eng.outputs;
        let rang = (self.doc.voices).ringing_runs(|voice| outputs.output_of(voice) == key);
        for (cue, run) in rang {
            if self.doc.model.engine().lets_ring(run) {
                let reason = BrokenReason::DeviceLost;
                self.feed(Input::ActionFailed { cue, run, reason }, now);
            }
        }
        for item in stood {
            if self.doc.model.engine().is_lost(item.0) {
                self.doc.lost_progress.retain(|(cue, ..)| *cue != item.0);
                self.doc.lost_progress.push(item);
            }
        }
        // A cue the loss left paused shows the time it stopped at now: with no device
        // rendering, progress would otherwise not be due until the device is back, and the
        // operator would see the time jump on the return.
        self.doc.last_progress = None;
        if last {
            // Nothing else scheduled before the loss may fire after the return: every other
            // active run (memo, Wait, control, Fade, group; broken runs with a pending
            // continue) stops.
            self.feed(Input::DeviceLost, now);
        }
        // Orphaned tails and anything the engine no longer owns on that device. On the
        // primary they are dated on the first sample its mixer renders after the outage
        // (`stop_floor`); another device's commands are dated so while it is away.
        let floor = if key == 0 { self.stop_floor() } else { None };
        let voices: Vec<VoiceId> = self
            .eng
            .outputs
            .on_output(key, self.doc.voices.playing_ids());
        self.doc.voices.unmeter(&voices);
        // A voice whose end was handled since the last meter read still has its last peaks
        // there, to be reported once more: rendered before the loss, they are not.
        let ended = (self.eng.outputs).on_output(key, self.doc.voices.gone_ids());
        self.doc.voices.unmeter(&ended);
        let commands = voices
            .into_iter()
            .map(|voice| {
                let at = self.doc.voices.stop_date(voice, now, floor);
                let fade = openlab_audio::Fade::NONE;
                (at, CommandKind::StopVoice { voice, fade })
            })
            .collect();
        self.send_commands(commands);
        self.auditions_lost(key, name, last);
        self.doc.warnings_dirty = true;
        failed
    }

    /// A show voice whose cue's patch now plays on another device than the voice (its device
    /// was changed, the cue put on a patch on another device, or a patch on the system output
    /// followed a new system default) moves there at once: returns `Input::DeviceMoved` for
    /// each, to feed after the patch resolutions. One whose new device is still opening plays
    /// on where it is until it plays (a later sync moves it). One whose new device is not
    /// connected or cannot be used stops as on a lost device, with the reason: its cue shows
    /// paused with its time standing still (as QLab 5).
    pub(super) fn follow_devices(&mut self, now: SampleTime) -> Vec<Input> {
        let doc = self.doc.id;
        let mut moved = Vec::new();
        let mut lost: Vec<(CueId, RunId, String, Option<String>)> = Vec::new();
        let shows = self.doc.voices.sounding();
        for (voice, cue, run) in shows.into_iter().chain(self.doc.auditions.sounding()) {
            // A voice whose run has ended or failed (its stop on its way) is no one's to move or
            // stop again: it would only repeat the notice.
            if !self.doc.model.holds_run(cue, run) {
                continue;
            }
            // An audition's goes by the patch it plays through, whichever its cue has.
            let patch = if is_audition_run(run) {
                (self.doc.auditions).plays_through(voice, self.doc.model.ws())
            } else {
                self.cue_patch(cue)
            };
            let Some(patch) = patch else {
                continue;
            };
            let patch = &patch;
            let here = self.eng.outputs.output_of(voice);
            match self.eng.patches.resolution(doc, *patch) {
                Some(PatchResolution::Mapped { .. }) => {
                    let there = self
                        .eng
                        .patches
                        .mixer_patch(doc, *patch)
                        .and_then(|slot| self.eng.patches.slot_output(slot));
                    if there.is_some_and(|t| t != here) {
                        moved.push(Input::DeviceMoved { cue, run });
                    }
                }
                Some(
                    r @ (PatchResolution::DeviceMissing { device }
                    | PatchResolution::ChannelsMissing { device, .. }),
                ) => {
                    // Its own device away: the loss deals with it.
                    if self
                        .eng
                        .outputs
                        .get(here)
                        .is_some_and(|o| &o.name == device)
                    {
                        continue;
                    }
                    let listed = self.eng.device_list().iter().any(|d| &d.name == device);
                    let why = match r {
                        PatchResolution::ChannelsMissing {
                            needed, available, ..
                        } => Some(format!(
                            "the patch needs output {needed}, openLab can use {available}"
                        )),
                        _ => self.eng.unusable.get(device).cloned(),
                    };
                    // Listed with nothing against it: its first open is under way.
                    if listed && why.is_none() {
                        continue;
                    }
                    let why = if listed { why } else { None };
                    lost.push((cue, run, device.clone(), why));
                }
                _ => {}
            }
        }
        if !lost.is_empty() {
            self.fail_on_unplayable(lost, now);
        }
        moved.extend(self.follow_inputs(now));
        moved
    }

    /// Runs whose voice was to move to a device that is not connected or cannot be used stop
    /// as on a lost device (`ActionFailed { device_lost }`: a hard stop, the cue shows paused
    /// with its time frozen, and any voice of its the engine no longer owns is stopped too),
    /// with a `device_lost` notice and log naming the device and why.
    fn fail_on_unplayable(
        &mut self,
        lost: Vec<(CueId, RunId, String, Option<String>)>,
        now: SampleTime,
    ) {
        let runs: Vec<(CueId, RunId)> = lost.iter().map(|(cue, run, ..)| (*cue, *run)).collect();
        self.fail_as_lost(&runs, now);
        let mut devices: Vec<(String, Option<String>, usize)> = Vec::new();
        for (_, _, device, why) in lost {
            match devices.iter_mut().find(|(d, ..)| *d == device) {
                Some((.., n)) => *n += 1,
                None => devices.push((device, why, 1)),
            }
        }
        for (device, why, n) in devices {
            let state = match why {
                Some(why) => format!("cannot be used ({why})"),
                None => "is not connected".to_owned(),
            };
            let place = if device == SYSTEM_OUTPUT {
                "the system output, with no output device selected on the Mac,".to_owned()
            } else {
                format!("audio device \"{device}\", which {state},")
            };
            let text = format!(
                "{n} cue(s) playing on a patch moved to {place} stopped; they start again from \
                 the beginning with GO once it plays"
            );
            self.eng.log_device(LogLevel::Error, text.clone());
            self.runtime(vec![RuntimeChange::Warning {
                warning: device_notice("device_lost", text, &device),
            }]);
        }
        self.doc.warnings_dirty = true;
    }

    /// Runs `runs` stop as on a lost device (`ActionFailed { device_lost }`: a hard stop, the
    /// cue shows paused with its time frozen, and any voice of its the engine no longer owns is
    /// stopped too).
    pub(super) fn fail_as_lost(&mut self, runs: &[(CueId, RunId)], now: SampleTime) {
        let (auditions, runs): (Vec<_>, Vec<_>) =
            runs.iter().partition(|(_, run)| is_audition_run(*run));
        self.end_auditions(auditions, now);
        let stood = self.doc.voices.progress(self.eng.rendered());
        let engine = self.doc.model.engine();
        self.doc
            .lost_progress
            .retain(|(cue, ..)| engine.is_lost(*cue));
        for (cue, run) in runs {
            self.feed(
                Input::ActionFailed {
                    cue,
                    run,
                    reason: BrokenReason::DeviceLost,
                },
                now,
            );
            // The engine ends an action whose length it knows up to a block ahead: a cue in
            // its post-wait can still have the end of its sound playing, on a device that is
            // still there, which the engine has no voice left to stop for.
            self.silence_orphans(Scope::Cue(cue), now);
        }
        for item in stood {
            if self.doc.model.engine().is_lost(item.0) {
                self.doc.lost_progress.retain(|(cue, ..)| *cue != item.0);
                self.doc.lost_progress.push(item);
            }
        }
        self.doc.last_progress = None;
    }

    /// Whether audio cue `cue`'s patch is mapped to device `name` on this machine (by name, or
    /// on the system output while `name` is the default output device).
    fn cue_on_device(&self, cue: CueId, name: &str) -> bool {
        self.cue_patch(cue)
            .is_some_and(|patch| self.patch_on_device(patch, name))
    }

    /// Whether `patch` is mapped to device `name` on this machine.
    pub(super) fn patch_on_device(&self, patch: PatchId, name: &str) -> bool {
        let ws = self.doc.model.ws();
        let system = self.eng.system_output();
        let entry = self.eng.config.machine.patch_entry(ws.id, patch);
        entry.and_then(|m| m.device_for(system.as_deref())) == Some(name)
    }

    /// Whether one of this workspace's patches plays on output `key`: mapped to a device that
    /// is there, its mixer patch on that output.
    fn plays_on(&self, key: OutputKey) -> bool {
        let (doc, patches) = (self.doc.id, &self.eng.patches);
        self.doc.model.ws().patches.iter().any(|p| {
            matches!(
                patches.resolution(doc, p.id),
                Some(PatchResolution::Mapped { .. })
            ) && patches
                .mixer_patch(doc, p.id)
                .and_then(|slot| patches.slot_output(slot))
                == Some(key)
        })
    }

    /// Whether some cue's sound plays on `patch`: an Audio cue, or a Video cue not known to
    /// have nothing to hear (as the pre-show check counts a patch's users).
    fn patch_in_use(&self, patch: PatchId) -> bool {
        self.doc
            .model
            .engine()
            .cues_on_patch(patch)
            .any(|c| !self.known_silent(c))
    }

    /// The device's notices: an outage, a mixer that could not be recovered, patches that map
    /// more device channels than the device has (`outputs_dropped`), patches whose crosspoints
    /// or device-output levels name device outputs it lacks (`patch_routing_beyond_device`),
    /// patches with no free mixer slot (`mixer_patches_exhausted`). Every notice about one
    /// patch names it in `patch`.
    pub(super) fn device_warnings(&self, list: &mut Vec<WireWarning>) {
        let eng = &*self.eng;
        eng.stage_faults
            .warnings(list, |key| eng.device_prefix(key));
        for (_, output) in self.eng.outputs.iter() {
            let Backend::Device(d) = &output.backend else {
                continue;
            };
            let name = &output.name;
            if let Some(why) = d.unrecoverable() {
                list.push(device_notice(
                    "device_unrecoverable",
                    format!(
                        "audio device \"{name}\": {why}; sound cannot come back: restart \
                         openLab"
                    ),
                    name,
                ));
            } else if d.is_down() && d.has_opened() && !d.is_resuming() {
                list.push(device_notice(
                    "device_lost",
                    format!(
                        "audio device \"{name}\" is lost: the cues that played on it were \
                         stopped, and cues on it cannot start; reconnecting"
                    ),
                    name,
                ));
            }
            if d.is_stalled() && !d.is_down() {
                list.push(device_notice(
                    "device_stalled",
                    format!(
                        "audio device \"{name}\" has stopped calling back: it is treated as \
                         lost if it stays silent"
                    ),
                    name,
                ));
            }
            if d.list_stuck() {
                list.push(notice(
                    "device_list_stuck",
                    "reading the output device list does not finish: devices plugged in or out \
                     are not seen"
                        .to_owned(),
                    None,
                ));
            }
            if d.info().outputs_dropped && !d.is_down() && d.has_opened() && !d.is_wide() {
                list.push(device_notice(
                    "outputs_dropped",
                    format!(
                        "audio device \"{name}\" has {} output channel(s), fewer than the {} \
                         the show was opened with: the others are not heard",
                        d.info().channels,
                        output.mixer.device_outputs()
                    ),
                    name,
                ));
            }
        }
        // Dropouts on a device this workspace plays on: one entry per device while they go
        // on, with how many so far.
        for (key, output) in self.eng.outputs.iter() {
            let Some(count) = self
                .eng
                .observe
                .sound
                .dropouts
                .get(&key)
                .and_then(|d| d.count())
            else {
                continue;
            };
            if !self.plays_on(key) {
                continue;
            }
            let name = &output.name;
            let mut dropouts = device_notice(
                "audio_dropouts",
                format!("audio device \"{name}\" dropped out {count} time(s): gaps in its sound"),
                name,
            );
            if let WireWarning::Notice { count: c, .. } = &mut dropouts {
                *c = Some(count);
            }
            list.push(dropouts);
        }
        let ws_id = self.doc.model.ws().id;
        for patch in &self.doc.model.ws().patches {
            let from = list.len();
            match self.eng.patches.resolution(self.doc.id, patch.id) {
                // A listed device that cannot be used: the patch says why. One still opening
                // (no reason yet) resolves the same way for a moment, and is not a problem.
                Some(PatchResolution::DeviceMissing { device })
                    if self.eng.unusable.contains_key(device) =>
                {
                    let why = self.eng.unusable.get(device).cloned().unwrap_or_default();
                    list.push(device_notice(
                        "patch_device_unusable",
                        format!(
                            "patch \"{}\": audio device \"{device}\" cannot be used: {why}: its \
                             cues cannot play",
                            patch.name
                        ),
                        device,
                    ));
                }
                // On the system output with no output device selected: no device to name, so
                // not a device's entry (the settings table words it the same).
                Some(PatchResolution::DeviceMissing { device })
                    if device == SYSTEM_OUTPUT
                        && self
                            .eng
                            .config
                            .machine
                            .patch_entry(ws_id, patch.id)
                            .is_some_and(|m| m.system) =>
                {
                    list.push(notice(
                        "patch_no_system_output",
                        format!(
                            "Patch \"{}\" is on the system output, but the Mac has no output \
                             device selected: its cues cannot play",
                            patch.name
                        ),
                        None,
                    ));
                }
                Some(PatchResolution::DeviceMissing { device })
                    if !self.eng.device_list().iter().any(|d| &d.name == device) =>
                {
                    list.push(device_notice(
                        "patch_device_missing",
                        format!(
                            "patch \"{}\": audio device \"{device}\" is not connected: its cues \
                             cannot play",
                            patch.name
                        ),
                        device,
                    ));
                }
                // The operator chose no device for it (a patch never mapped gets the default),
                // or there has been no device to give it the default (the engine started with
                // none), and some cue plays on it: a spare patch with no device stops nothing.
                Some(PatchResolution::Unmapped)
                    if self
                        .eng
                        .config
                        .machine
                        .patch_entry(ws_id, patch.id)
                        .map_or(self.eng.no_device_yet(), |m| m.is_none())
                        && self.patch_in_use(patch.id) =>
                {
                    list.push(notice(
                        "patch_no_device",
                        format!(
                            "patch \"{}\" has no audio device: its cues cannot play",
                            patch.name
                        ),
                        None,
                    ));
                }
                _ => {}
            }
            if let Some(PatchResolution::ChannelsMissing {
                device,
                needed,
                available,
            }) = self.eng.patches.resolution(self.doc.id, patch.id)
            {
                // The device itself may have the channels: openLab uses at most 64 outputs of a
                // device (the offline driver, as many as its mixer has).
                let has = self
                    .eng
                    .device_list()
                    .into_iter()
                    .find(|d| &d.name == device)
                    .map_or(*available, |d| d.output_channels);
                let message = if has >= *needed {
                    format!(
                        "patch \"{}\" maps channel {needed} of \"{device}\", but openLab uses \
                         only its first {available} outputs: its cues cannot play",
                        patch.name
                    )
                } else {
                    format!(
                        "patch \"{}\" maps {needed} channel(s) of \"{device}\", which has \
                         {has}: its cues cannot play",
                        patch.name
                    )
                };
                list.push(device_notice("outputs_dropped", message, device));
            }
            about_patch(list, from, patch.id);
        }
        for patch in &self.doc.model.ws().patches {
            let (Some((needed, available)), Some(PatchResolution::Mapped { device, .. })) = (
                self.eng.patches.routing_beyond(self.doc.id, patch.id),
                self.eng.patches.resolution(self.doc.id, patch.id),
            ) else {
                continue;
            };
            let from = list.len();
            list.push(device_notice(
                "patch_routing_beyond_device",
                format!(
                    "patch \"{}\" routes to device output {needed}, but \"{device}\" has \
                     {available} here: that routing is kept and not heard",
                    patch.name
                ),
                device,
            ));
            about_patch(list, from, patch.id);
        }
        for &id in self.eng.patches.exhausted(self.doc.id) {
            let name = self
                .doc
                .model
                .ws()
                .patches
                .iter()
                .find(|p| p.id == id)
                .map_or("", |p| p.name.as_str());
            let from = list.len();
            list.push(notice(
                "mixer_patches_exhausted",
                format!(
                    "patch \"{name}\" cannot play: all {} mixer patches are in use",
                    self.eng.patches.capacity()
                ),
                None,
            ));
            about_patch(list, from, id);
        }
    }
}

/// Names output patch `patch` on the notices from index `from` on: what the pre-show check reads
/// to leave out the trouble of a patch no cue plays on.
fn about_patch(list: &mut [WireWarning], from: usize, patch: PatchId) {
    for warning in list.iter_mut().skip(from) {
        if let WireWarning::Notice { patch: about, .. } = warning {
            *about = Some(patch);
        }
    }
}

impl Engine {
    /// Why the device of a `device_missing` resolution, though listed, does not play.
    pub(super) fn unusable_reason(&self, resolution: &PatchResolution) -> Option<&String> {
        match resolution {
            PatchResolution::DeviceMissing { device } => self.unusable.get(device),
            _ => None,
        }
    }

    /// What starts a message about output `key`'s device: its name while several devices are
    /// open, nothing with one (whose messages need not say which).
    pub(super) fn device_prefix(&self, key: OutputKey) -> String {
        match self.outputs.get(key) {
            Some(o) if self.outputs.len() > 1 => format!("audio device \"{}\": ", o.name),
            _ => String::new(),
        }
    }

    /// Output `key`'s stream runs at another buffer size than it asked for (the device could
    /// not do it and negotiation took the nearest it could): a `warn` log says so.
    pub(super) fn check_buffer(&mut self, key: OutputKey) {
        let Some(o) = self.outputs.get(key) else {
            return;
        };
        let Backend::Device(d) = &o.backend else {
            return;
        };
        if let (Some(asked), Some(got)) = (d.requested_buffer(), d.info().block_frames)
            && asked != got
        {
            let message = format!(
                "audio device \"{}\" cannot use {asked}-frame buffers; it plays with {got}",
                o.name
            );
            self.log_device(LogLevel::Warn, message);
        }
    }

    /// The device the system's default output is now, by the last list read (the system output
    /// of a patch plays there); `None` when the list marks none, and for the offline driver.
    pub(super) fn system_output(&self) -> Option<String> {
        let d = self.outputs.primary().backend.device()?;
        d.listed()
            .iter()
            .find(|l| l.is_default)
            .map(|l| l.name.clone())
    }

    /// The output devices for a `list_devices` request.
    pub(super) fn device_list(&self) -> Vec<DeviceEntry> {
        match self.outputs.primary().backend.device() {
            Some(d) => d
                .listed()
                .iter()
                .map(|l| DeviceEntry {
                    name: l.name.clone(),
                    output_channels: u32::from(l.max_channels()),
                    is_default: l.is_default,
                    buffer_frames: self.config.machine.buffer_frames_for(&l.name),
                    state: self.output_on(Some(&l.id), &l.name).map(|(_, o)| o.state()),
                    primary: self.output_on(Some(&l.id), &l.name).map(|(k, _)| k) == Some(0),
                })
                .collect(),
            None => self
                .config
                .devices
                .iter()
                .map(|d| DeviceEntry {
                    name: d.name.clone(),
                    output_channels: d.output_channels,
                    is_default: false,
                    buffer_frames: self.config.machine.buffer_frames_for(&d.name),
                    state: self.output_on(None, &d.name).map(|(_, o)| o.state()),
                    primary: self.output_on(None, &d.name).map(|(k, _)| k) == Some(0),
                })
                .collect(),
        }
    }

    /// The engine's output on the listed device with host id `id` (by `name` for the offline
    /// driver, whose devices have no id), if it has one. By id: two interfaces of one model
    /// share a name.
    fn output_on(&self, id: Option<&str>, name: &str) -> Option<(OutputKey, &Output)> {
        self.outputs
            .iter()
            .find(|(_, o)| match (o.backend.device(), id) {
                (Some(d), Some(id)) => d.info().device_id == id,
                (None, None) => o.name == name,
                _ => false,
            })
    }
}

/// The device patches resolve against while `d` plays: its name, with the mixer outputs that
/// reach it.
pub(super) fn playable_device(d: &Device) -> DeviceInfo {
    DeviceInfo {
        name: d.info().name.clone(),
        output_channels: u32::from(d.info().channels),
    }
}

/// A block of `frames` at a device's rate `local` in frames of the master clock (`master`),
/// rounded up: the lookahead must never be shorter than any device's block.
pub(super) fn master_block(frames: u64, local: u32, master: u32) -> u64 {
    if local == master || local == 0 {
        return frames;
    }
    let (l, m) = (u128::from(local), u128::from(master));
    u64::try_from((u128::from(frames) * m).div_ceil(l)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::master_block;

    /// The lookahead in master frames is never shorter than a device's block at its own rate.
    #[test]
    fn a_device_block_at_another_rate_is_rounded_up_in_master_frames() {
        assert_eq!(master_block(512, 48_000, 48_000), 512);
        assert_eq!(master_block(512, 44_100, 48_000), 558);
        assert_eq!(master_block(96, 12_000, 8_000), 64);
        assert_eq!(master_block(97, 12_000, 8_000), 65);
        assert_eq!(master_block(512, 0, 48_000), 512);
    }
}
