// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Mic cues (CT-02, AUD-20) through the control loop and the input thread, on virtual input
//! devices fed a block at a time in step with the offline render: what reaches the outputs and
//! at what level, GO, stop, panic, fades, edits while playing, an input missing, lost and back,
//! microphone access refused, and input and output clocks that drift apart. Each test is named
//! after the flow it covers; the app's parts of those flows are tested in the apps. Sample time
//! is virtual; the only real-time waits are the offline driver's bounded ones for the input
//! thread.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::show::*;
use openlab_audio::{MicAccess, OpenErrorKind};
use openlab_core::protocol::{
    ClientMessage, LogKind, OkBody, Outcome, Request, ResultData, ServerMessage, TransportAction,
};
use openlab_core::{
    Command, Crosspoint, Cue, CueKind, CueLevels, CueOutput, CueProblem, CueProperty, CueState,
    FadeCurve, FadeLevels, InputDevice, InputDeviceEntry, InputPatch, InputPatchId,
    InputResolution, MicrophoneAccess, Workspace, db_to_gain,
};
use openlab_engine::control::inputs::InputConfig;
use openlab_engine::control::inputs::virtual_input::VirtualInputs;
use openlab_engine::control::offline::OfflineShow;
use uuid::Uuid;

pub(crate) const DEVICE: &str = "USB Interface";
pub(crate) const OTHER: &str = "Desk Inputs";
/// Each channel of [`DEVICE`] carries a steady level of its own; [`OTHER`]'s are these halved.
const DC: [f32; 4] = [0.1, 0.2, 0.4, 0.8];
const MASTER_DB: f64 = -6.0;

pub(crate) fn input_id(n: u128) -> InputPatchId {
    InputPatchId(Uuid::from_u128(0x1A00 + n))
}

pub(crate) fn input_patch(n: u128, device: &str) -> InputPatch {
    InputPatch {
        id: input_id(n),
        name: format!("Input {n}"),
        device: InputDevice::Named {
            name: device.into(),
        },
    }
}

/// A Mic cue reading `channels` channels of input patch `input` from `first`, out through the
/// main patch: input 1 to output 1, input 2 to output 2, master at [`MASTER_DB`].
pub(crate) fn mic(n: u128, input: Option<u128>, channels: u16, first: u16) -> Cue {
    let crosspoints = (0..u32::from(channels.min(2)))
        .map(|i| Crosspoint {
            input: i,
            output: i,
            db: 0.0,
            mute: false,
        })
        .collect();
    cue(
        n,
        CueKind::Mic {
            input_patch: input.map(input_id),
            channels,
            first_channel: first,
            patch: Some(patch_id()),
            duration: 0.0,
            levels: Box::new(CueLevels {
                master_db: MASTER_DB,
                outputs: vec![
                    CueOutput {
                        db: 0.0,
                        mute: false,
                    };
                    2
                ],
                crosspoints,
                gangs: vec![],
                input_db: vec![],
                trim_db: 0.0,
                output_trim_db: vec![],
            }),
            effects: Default::default(),
        },
    )
}

/// What device `device`'s channel `ch` carries.
fn level(device: &str, ch: usize) -> f32 {
    let dc = DC.get(ch).copied().unwrap_or(0.0);
    if device == OTHER { dc / 2.0 } else { dc }
}

/// What the virtual inputs carry.
#[derive(Clone, PartialEq)]
pub(crate) enum Signal {
    /// Each channel its steady level ([`level`]).
    Levels,
    /// Channel 1 a sine of this frequency at full scale, channel 2 each frame's index
    /// (/ [`COUNTER_SCALE`]): what plays shows how far behind its input the output is.
    SineAndCounter(f64),
    /// Channel `channel` (0-based) of every device plays `wave` from the device's first frame
    /// (silence after it); the others their steady levels.
    Wave {
        channel: usize,
        wave: std::sync::Arc<Vec<f32>>,
    },
}

/// Frames per unit of the counter channel: 9 minutes at the test rate stays under full scale.
const COUNTER_SCALE: f64 = (1u32 << 22) as f64;

/// An offline show with the virtual inputs `inputs`, fed each block before it renders.
pub(crate) struct Rig {
    pub(crate) s: OfflineShow,
    pub(crate) inputs: VirtualInputs,
    /// Plugged devices and their channels.
    devices: BTreeMap<String, u16>,
    /// Per device: how many parts per million its clock runs faster than the output's
    /// (slower when negative), and the frames of each of its callbacks (the block if none).
    pub(crate) clock: BTreeMap<String, (i64, usize)>,
    /// Input frames each device's clock owes but has not delivered yet (less than a callback).
    due: BTreeMap<String, f64>,
    /// Frames each device has delivered or missed.
    written: BTreeMap<String, u64>,
    /// Callbacks each device misses from now on: their frames never arrive, and it does not say.
    pub(crate) missed: BTreeMap<String, u64>,
    /// What the inputs carry.
    pub(crate) signal: Signal,
    /// What was broadcast while it ran, taken as it goes (as a client reads it).
    out: Vec<ServerMessage>,
    /// The show's rate and block.
    rate: u32,
    block: u64,
}

impl Rig {
    /// `cues`, with input patch 1 on [`DEVICE`] (4 channels, plugged) and 2 on [`OTHER`] (not
    /// plugged), after `setup`; the inputs are surveyed and every wanted one is open.
    pub(crate) fn new(cues: Vec<Cue>, setup: impl FnOnce(&mut Workspace, &VirtualInputs)) -> Self {
        Self::with_mixer(cues, mixer_config(), setup)
    }

    /// [`Self::new`] at another rate and block.
    pub(crate) fn at(
        rate: u32,
        block: u64,
        cues: Vec<Cue>,
        setup: impl FnOnce(&mut Workspace, &VirtualInputs),
    ) -> Self {
        Self::at_with(rate, block, cues, setup, |_| {})
    }

    /// [`Self::at`], its engine's config changed by `tweak` (its MIDI devices, say).
    pub(crate) fn at_with(
        rate: u32,
        block: u64,
        cues: Vec<Cue>,
        setup: impl FnOnce(&mut Workspace, &VirtualInputs),
        tweak: impl FnOnce(&mut openlab_engine::control::ControlConfig),
    ) -> Self {
        Self::build(
            cues,
            mixer_config_at(rate, block),
            rate,
            block,
            setup,
            tweak,
        )
    }

    /// [`Self::new`] on a mixer made with `mixer`.
    fn with_mixer(
        cues: Vec<Cue>,
        mixer: openlab_audio::MixerConfig,
        setup: impl FnOnce(&mut Workspace, &VirtualInputs),
    ) -> Self {
        Self::build(cues, mixer, RATE, BLOCK, setup, |_| {})
    }

    fn build(
        cues: Vec<Cue>,
        mixer: openlab_audio::MixerConfig,
        rate: u32,
        block: u64,
        setup: impl FnOnce(&mut Workspace, &VirtualInputs),
        tweak: impl FnOnce(&mut openlab_engine::control::ControlConfig),
    ) -> Self {
        let inputs = VirtualInputs::default();
        inputs.plug(DEVICE, 4);
        let mut ws = workspace(cues);
        ws.input_patches = vec![input_patch(1, DEVICE), input_patch(2, OTHER)];
        setup(&mut ws, &inputs);
        let mut c = config_at(&ws, rate, block);
        c.inputs = InputConfig::Virtual(inputs.clone());
        tweak(&mut c);
        let mut s = OfflineShow::new(ws, mixer, c).unwrap();
        s.settle_media();
        let mut rig = Rig {
            s,
            inputs,
            devices: BTreeMap::from([(DEVICE.to_owned(), 4)]),
            clock: BTreeMap::new(),
            due: BTreeMap::new(),
            written: BTreeMap::new(),
            missed: BTreeMap::new(),
            signal: Signal::Levels,
            out: Vec::new(),
            rate,
            block,
        };
        rig.settle();
        rig
    }

    pub(crate) fn settle(&mut self) {
        assert!(self.s.wait_for(|c| c.inputs_settled()), "the input thread");
    }

    pub(crate) fn plug(&mut self, name: &str, channels: u16) {
        self.inputs.plug(name, channels);
        self.devices.insert(name.to_owned(), channels);
        self.settle();
    }

    pub(crate) fn unplug(&mut self, name: &str) {
        self.inputs.unplug(name);
        self.devices.remove(name);
        self.settle();
    }

    /// Renders `frames` (whole blocks). Before each block every open device delivers the
    /// callbacks its clock has made by then.
    pub(crate) fn run(&mut self, frames: u64) {
        let until = self.s.rendered() + frames;
        while self.s.rendered() < until {
            for (name, &channels) in &self.devices {
                let (ppm, n) = (self.clock.get(name).copied()).unwrap_or((0, self.block as usize));
                let due = self.due.entry(name.clone()).or_default();
                *due += self.block as f64 * (1.0 + ppm as f64 / 1e6);
                while *due >= n as f64 {
                    *due -= n as f64;
                    let from = self.written.get(name).copied().unwrap_or(0);
                    if let Some(left) = self.missed.get_mut(name).filter(|n| **n > 0) {
                        *left -= 1;
                        *self.written.entry(name.clone()).or_default() += n as u64;
                        continue;
                    }
                    let width = usize::from(channels);
                    let block: Vec<f32> = (0..n * width)
                        .map(|k| {
                            let (frame, ch) = (from + (k / width) as u64, k % width);
                            match (&self.signal, ch) {
                                (Signal::SineAndCounter(f), 0) => {
                                    let t = frame as f64 / f64::from(self.rate);
                                    (2.0 * std::f64::consts::PI * f * t).sin() as f32
                                }
                                (Signal::SineAndCounter(_), 1) => {
                                    (frame as f64 / COUNTER_SCALE) as f32
                                }
                                (Signal::Wave { channel, wave }, c) if c == *channel => {
                                    let at = usize::try_from(frame).unwrap();
                                    wave.get(at).copied().unwrap_or(0.0)
                                }
                                _ => level(name, ch),
                            }
                        })
                        .collect();
                    if self.inputs.write(name, &block) {
                        *self.written.entry(name.clone()).or_default() += n as u64;
                    }
                }
            }
            self.s.step();
            let out = self.s.take_outbound();
            self.out.extend(out);
        }
    }

    /// What was broadcast since the last call.
    pub(crate) fn take_out(&mut self) -> Vec<ServerMessage> {
        let out = self.s.take_outbound();
        self.out.extend(out);
        std::mem::take(&mut self.out)
    }

    pub(crate) fn state(&self, n: u128) -> CueState {
        self.s.control().engine().state(id(n))
    }

    fn problems(&self, n: u128) -> Vec<CueProblem> {
        self.s.control().engine().problems(id(n)).to_vec()
    }

    /// The last `frames` of output channel `ch`.
    fn tail(&self, ch: usize, frames: usize) -> Vec<f32> {
        let all = self.s.audio();
        let width = all.len() / usize::try_from(self.s.rendered()).unwrap().max(1);
        let from = all.len().saturating_sub(frames * width);
        all[from..]
            .iter()
            .skip(ch)
            .step_by(width)
            .copied()
            .collect()
    }

    pub(crate) fn edit(&mut self, command: Command) {
        let rid = self.s.request_id();
        let replies = self.s.send(ClientMessage::Command {
            id: rid,
            command: Box::new(command),
            coalesce: None,
        });
        assert!(
            !replies.iter().any(|m| matches!(
                m,
                ServerMessage::Result {
                    outcome: Outcome::Error(_),
                    ..
                }
            )),
            "{replies:?}"
        );
        self.settle();
    }

    /// Sets Mic cue `n`'s kind fields from `json`, as the inspector does.
    fn set_fields(&mut self, n: u128, json: serde_json::Value) {
        self.edit(Command::SetCueProperty {
            id: id(n),
            property: CueProperty::KindFields {
                value: json.as_object().unwrap().clone(),
            },
        });
    }

    fn device_log(&self) -> Vec<String> {
        self.s
            .control()
            .show_log()
            .tail(500)
            .into_iter()
            .filter(|e| e.kind == LogKind::Device)
            .map(|e| e.message)
            .collect()
    }
}

/// Asserts every sample of `x` is `want` (to float rounding).
fn steady(x: &[f32], want: f32, what: &str) {
    assert!(!x.is_empty(), "{what}: nothing rendered");
    for (i, v) in x.iter().enumerate() {
        assert!(
            (v - want).abs() < 1e-4,
            "{what}: sample {i} is {v}, not {want}"
        );
    }
}

fn silent(x: &[f32], what: &str) {
    steady(x, 0.0, what);
}

/// The level of input channel `ch` of [`DEVICE`] at the outputs: through the master.
fn heard(device: &str, ch: usize) -> f32 {
    level(device, ch) * db_to_gain(MASTER_DB)
}

const SECOND: u64 = RATE as u64;

/// Add a Mic cue: one made with no input or output patch shows it is broken, for each.
#[test]
fn add_a_mic_cue() {
    let mut r = Rig::new(vec![], |_, _| {});
    let mut c = mic(1, None, 1, 1);
    if let CueKind::Mic { patch, .. } = &mut c.kind {
        *patch = None;
    }
    r.edit(Command::AddCue {
        at: openlab_core::Position {
            list: list_id(),
            parent: None,
            index: 0,
        },
        cue: c,
        auto_number: false,
    });
    assert_eq!(
        r.problems(1),
        vec![CueProblem::NoInputPatch, CueProblem::NoPatch]
    );
    assert_eq!(r.state(1), CueState::Broken);
}

/// Set the input and output on the I/O tab: picking an input patch, channels and first channel
/// and an output patch clears the cue's problems; channels past the device's are a reason.
#[test]
fn set_the_input_and_output_on_the_io_tab() {
    let mut r = Rig::new(vec![mic(1, None, 1, 1)], |_, _| {});
    assert_eq!(r.problems(1), vec![CueProblem::NoInputPatch]);
    r.set_fields(
        1,
        serde_json::json!({"input_patch": input_id(1), "channels": 2, "first_channel": 3}),
    );
    assert_eq!(r.problems(1), vec![], "4 channels, the cue reads 3 and 4");
    r.set_fields(1, serde_json::json!({"first_channel": 4}));
    assert!(
        matches!(
            r.problems(1).as_slice(),
            [CueProblem::InputChannelsMissing {
                needed: 5,
                available: 4,
                ..
            }]
        ),
        "{:?}",
        r.problems(1)
    );
    r.set_fields(1, serde_json::json!({"first_channel": 3}));
    assert_eq!(r.problems(1), vec![]);
    r.s.transport(TransportAction::Go {
        list: list_id(),
        audition: false,
    });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 512), heard(DEVICE, 2), "output 1 plays input 3");
}

/// Start a Mic cue and hear it: GO plays the cue's input channels out of the outputs they are
/// routed to, at the cue's levels, until stopped (no duration); its meters move.
#[test]
fn start_a_mic_cue_and_hear_it() {
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 3)], |_, _| {});
    assert!(r.problems(1).is_empty(), "{:?}", r.problems(1));
    r.take_out();
    go(&mut r.s);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 1024), heard(DEVICE, 2), "output 1: input 3");
    steady(&r.tail(1, 1024), heard(DEVICE, 3), "output 2: input 4");
    // It plays on: no length, no end.
    r.run(4 * SECOND);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 1024), heard(DEVICE, 2), "still playing");
    // The cue's meters are the levels it plays.
    let meters: Vec<_> = r
        .take_out()
        .into_iter()
        .filter_map(|m| match m {
            ServerMessage::Meters { cues, .. } => Some(cues),
            _ => None,
        })
        .flatten()
        .filter(|c| c.cue == id(1))
        .collect();
    // The input callbacks and the render allocated nothing (debug builds count it).
    assert!(
        !r.s.control()
            .show_log()
            .tail(500)
            .iter()
            .any(|e| e.message.contains("real-time violation")),
        "an allocation on the audio path"
    );
    let last = meters.last().expect("Mic cue meters");
    assert!(
        last.peaks.iter().any(|p| *p > 0.0),
        "its meters move: {last:?}"
    );
}

/// Stop, panic and a set duration: Stop and Panic end the sound and the cue goes idle; with a
/// duration the cue ends by itself; a Fade cue fades it out and stops it.
#[test]
fn stop_panic_and_a_set_duration() {
    let mut fade = cue(
        2,
        CueKind::Fade {
            picture_effects: Default::default(),
            target: Some(id(1)),
            duration: 0.5,
            curve: openlab_core::FadeCueCurve::like(FadeCurve::Linear),
            levels: FadeLevels {
                gangs: Box::default(),
                input_db: Box::default(),
                master_db: Some(openlab_core::SILENCE_DB),
                output_db: vec![],
                crosspoints: vec![],
            },
            stop_target_when_done: true,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    );
    fade.number = Some("2".into());
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 3), fade], |_, _| {});
    let playing = |r: &mut Rig| {
        r.s.transport(TransportAction::Start {
            cue: id(1),
            audition: false,
        });
        r.run(SECOND / 2);
        assert_eq!(r.state(1), CueState::Running);
        steady(&r.tail(0, 256), heard(DEVICE, 2), "playing");
    };
    playing(&mut r);
    r.s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Idle, "stopped");
    silent(&r.tail(0, 1024), "after Stop");

    playing(&mut r);
    r.s.transport(TransportAction::PANIC);
    r.run(SECOND);
    assert_eq!(r.state(1), CueState::Idle, "panicked");
    silent(&r.tail(0, 1024), "after Panic");

    playing(&mut r);
    r.s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    r.run(SECOND / 4);
    let mid = r.tail(0, 1)[0];
    assert!(
        mid > 0.0 && mid < heard(DEVICE, 2) * 0.9,
        "half way down the fade: {mid}"
    );
    r.run(SECOND);
    assert_eq!(r.state(1), CueState::Idle, "the fade stopped it");
    silent(&r.tail(0, 1024), "faded out");

    r.set_fields(1, serde_json::json!({"duration": 1.0}));
    let at = r.s.now();
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    r.run(SECOND);
    assert_eq!(r.state(1), CueState::Idle, "its duration ended it");
    let out = r.s.channel(0);
    let sounded = out[at as usize..]
        .iter()
        .filter(|v| (**v - heard(DEVICE, 2)).abs() < 1e-4)
        .count() as u64;
    // Less the input's delay at the start (the cushion its tap writes: two blocks here).
    assert!(
        sounded.abs_diff(SECOND - 2 * BLOCK) <= BLOCK,
        "it played its duration: {sounded} frames"
    );
}

/// Levels, trims and routing while playing: an edit is heard at once, with no restart.
#[test]
fn levels_trims_and_routing_while_playing() {
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 1)], |_, _| {});
    go(&mut r.s);
    r.run(SECOND / 2);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "before");
    let mut kind =
        r.s.control()
            .workspace()
            .find_cue(id(1))
            .unwrap()
            .kind
            .clone();
    let CueKind::Mic { levels, .. } = &mut kind else {
        panic!()
    };
    levels.master_db = 0.0;
    // Input 2 to output 1 as well, input 1's level down 6 dB, output 2's trim down 6 dB.
    levels.crosspoints.push(Crosspoint {
        input: 1,
        output: 0,
        db: 0.0,
        mute: false,
    });
    levels.input_db = vec![MASTER_DB, 0.0];
    levels.output_trim_db = vec![0.0, MASTER_DB];
    r.edit(Command::SetCueProperty {
        id: id(1),
        property: CueProperty::Kind { value: kind },
    });
    r.run(SECOND / 4);
    let g = db_to_gain(MASTER_DB);
    steady(&r.tail(0, 256), DC[0] * g + DC[1], "output 1: both inputs");
    steady(&r.tail(1, 256), DC[1] * g, "output 2: trimmed");
    assert_eq!(r.state(1), CueState::Running);
}

/// Broken reasons: each differs and clears when fixed; a running cue whose input goes stops
/// broken, and the show plays on.
#[test]
fn broken_reasons() {
    let wav = wav(&dc(4 * SECOND as usize, 0.25));
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 1), audio(2, &wav, 1)], |_, _| {});
    assert!(r.problems(1).is_empty());
    r.set_fields(1, serde_json::json!({"input_patch": null}));
    assert_eq!(r.problems(1), vec![CueProblem::NoInputPatch]);
    r.set_fields(
        1,
        serde_json::json!({"input_patch": input_id(1), "patch": null}),
    );
    assert_eq!(r.problems(1), vec![CueProblem::NoPatch]);
    r.set_fields(
        1,
        serde_json::json!({"patch": patch_id(), "channels": 2, "first_channel": 4}),
    );
    assert!(matches!(
        r.problems(1).as_slice(),
        [CueProblem::InputChannelsMissing { .. }]
    ));
    r.set_fields(
        1,
        serde_json::json!({"first_channel": 1, "input_patch": input_id(2)}),
    );
    assert!(
        matches!(
            r.problems(1).as_slice(),
            [CueProblem::InputUnavailable {
                resolution: InputResolution::DeviceMissing { .. },
                ..
            }]
        ),
        "{:?}",
        r.problems(1)
    );
    r.set_fields(1, serde_json::json!({"input_patch": input_id(1)}));
    assert!(r.problems(1).is_empty(), "{:?}", r.problems(1));

    // Running, then its input fails: it stops broken; the Audio cue plays on.
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    r.inputs.fail_opens(DEVICE, Some(OpenErrorKind::Backend));
    r.unplug(DEVICE);
    r.run(SECOND / 4);
    assert!(r.s.control().engine().is_lost(id(1)));
    assert_eq!(r.state(2), CueState::Running, "the Audio cue plays on");
    silent(&r.tail(0, 256), "output 1: the Mic cue is silent");
    steady(&r.tail(1, 256), 0.25, "output 2: the Audio cue alone");
    assert!(
        matches!(
            r.problems(1).as_slice(),
            [CueProblem::InputUnavailable {
                resolution: InputResolution::DeviceMissing { .. },
                ..
            }]
        ),
        "{:?}",
        r.problems(1)
    );
}

/// Unplugged input device: a playing Mic cue stops as on a lost device, other cues play on and
/// a warning is logged; back again, nothing starts by itself and GO plays the cue again.
#[test]
fn unplugged_input_device() {
    let wav = wav(&dc(8 * SECOND as usize, 0.25));
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 2), audio(2, &wav, 1)], |_, _| {});
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.s.transport(TransportAction::Start {
        cue: id(2),
        audition: false,
    });
    r.run(SECOND / 2);
    steady(&r.tail(0, 256), heard(DEVICE, 1), "the Mic cue on output 1");
    steady(&r.tail(1, 256), 0.25, "the Audio cue on output 2");
    r.take_out();
    r.unplug(DEVICE);
    r.run(SECOND / 4);
    assert!(r.s.control().engine().is_lost(id(1)), "paused by the loss");
    silent(&r.tail(0, 256), "the Mic cue stopped");
    steady(&r.tail(1, 256), 0.25, "the Audio cue plays on");
    assert_eq!(r.state(2), CueState::Running);
    let notices = warnings(&r.take_out());
    assert!(
        notices.iter().any(|w| matches!(
            w,
            openlab_core::protocol::WireWarning::Notice { code, .. } if code == "input_lost"
        )),
        "{notices:?}"
    );
    assert!(
        r.device_log()
            .iter()
            .any(|l| l.contains(DEVICE) && l.contains("lost")),
        "{:?}",
        r.device_log()
    );
    // Back: open again, nothing starts by itself.
    r.plug(DEVICE, 4);
    r.inputs.advance(Duration::from_secs(5));
    r.settle();
    r.run(SECOND / 2);
    assert!(r.inputs.is_open(DEVICE), "reopened");
    silent(&r.tail(0, 256), "nothing starts by itself");
    assert!(r.problems(1).is_empty(), "{:?}", r.problems(1));
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 1), "GO plays it again");
}

/// Microphone permission refused after the input opened (the system's prompt answered no, or
/// the setting changed while the show runs): the input closes, a playing Mic cue stops as on
/// a lost input, and the others show the access problem before GO.
#[test]
fn microphone_access_refused_after_the_input_opened() {
    let mut r = Rig::new(
        vec![mic(1, Some(1), 1, 1), mic(2, Some(1), 1, 2)],
        |_, _| {},
    );
    go(&mut r.s);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    assert!(r.problems(2).is_empty(), "{:?}", r.problems(2));
    r.inputs.set_access(MicAccess::Denied);
    r.inputs.advance(Duration::from_secs(1));
    r.settle();
    r.run(SECOND / 4);
    assert!(
        r.s.control().engine().is_lost(id(1)),
        "stopped as on a loss"
    );
    assert!(!r.inputs.is_open(DEVICE), "closed");
    assert!(
        matches!(
            r.problems(2).as_slice(),
            [CueProblem::InputUnavailable {
                resolution: InputResolution::PermissionDenied { .. },
                ..
            }]
        ),
        "{:?}",
        r.problems(2)
    );
}

/// The engine not watching its inputs for a while (the process frozen, its thread starved)
/// is no evidence that an input stopped: a Mic cue plays on, as an output's watchdog has it.
#[test]
fn a_frozen_engine_stops_no_mic_cue() {
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, _| {});
    go(&mut r.s);
    r.run(SECOND / 2);
    r.inputs.advance(Duration::from_secs(4));
    r.settle();
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "plays on");
}

/// Microphone permission: access refused gives the "no microphone access" reason and opens
/// nothing; once given the cue plays without a restart.
#[test]
fn microphone_permission() {
    let wav = wav(&dc(4 * SECOND as usize, 0.25));
    let mut r = Rig::new(
        vec![mic(1, Some(1), 2, 1), audio(2, &wav, 1)],
        |_, inputs| {
            inputs.set_access(MicAccess::Denied);
        },
    );
    assert!(
        matches!(
            r.problems(1).as_slice(),
            [CueProblem::InputUnavailable {
                resolution: InputResolution::PermissionDenied { .. },
                ..
            }]
        ),
        "{:?}",
        r.problems(1)
    );
    assert_eq!(r.inputs.opens(), 0, "nothing opened while refused");
    assert!(r.problems(2).is_empty(), "only the Mic cue is affected");
    // A device that refuses the open itself (Windows privacy settings) reads the same.
    r.inputs.set_access(MicAccess::Granted);
    r.inputs
        .fail_opens(DEVICE, Some(OpenErrorKind::PermissionDenied));
    r.settle();
    assert!(
        matches!(
            r.problems(1).as_slice(),
            [CueProblem::InputUnavailable {
                resolution: InputResolution::PermissionDenied { .. },
                ..
            }]
        ),
        "{:?}",
        r.problems(1)
    );
    r.inputs.fail_opens(DEVICE, None);
    r.inputs.advance(Duration::from_secs(5));
    r.settle();
    assert!(r.problems(1).is_empty(), "{:?}", r.problems(1));
    go(&mut r.s);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "plays once allowed");
}

/// Different input and output devices: an input clock faster than the output's for a long
/// stretch never builds up delay (within the input's and output's buffers, as QLab 5 bounds
/// it), nothing is dropped, and a stalled input is a loss, never a hang of the output.
#[test]
fn different_input_and_output_devices() {
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 1)], |_, _| {});
    r.signal = Signal::SineAndCounter(200.0);
    r.clock.insert(DEVICE.to_owned(), (300, BLOCK as usize));
    go(&mut r.s);
    for _ in 0..10 {
        r.run(2 * SECOND);
        // The input thread's clock keeps up with the audio (its counts are logged on each
        // survey).
        r.inputs.advance(Duration::from_secs(2));
        r.settle();
        let d = delay(&r);
        assert!(d <= bound(BLOCK as usize), "{d} frames behind");
        assert_eq!(r.state(1), CueState::Running);
    }
    assert!(
        !r.device_log()
            .iter()
            .any(|l| l.contains("dropped") || l.contains("repeated")),
        "{:?}",
        r.device_log()
    );
    // Stalled: no callbacks for long enough, watched as it goes, is a loss; the output goes
    // on.
    r.devices.clear();
    let before = r.s.rendered();
    for _ in 0..50 {
        r.inputs.advance(Duration::from_millis(80));
        r.run(BLOCK * 2);
    }
    assert_eq!(
        r.s.rendered(),
        before + 100 * BLOCK,
        "the output renders on"
    );
    assert!(r.s.control().engine().is_lost(id(1)));
    assert!(
        r.device_log()
            .iter()
            .any(|l| l.contains("stopped delivering audio")),
        "{:?}",
        r.device_log()
    );
}

/// How far behind its input output 2 plays now (the counter on input 2, through the master):
/// input frames written less the newest frame index played in the last block.
fn delay(r: &Rig) -> f64 {
    let newest = r.tail(1, BLOCK as usize).into_iter().fold(0.0f32, f32::max);
    let played = f64::from(newest / db_to_gain(MASTER_DB)) * COUNTER_SCALE;
    r.written[DEVICE] as f64 - played
}

/// The most a Mic cue's output may lag its input with input callbacks of `callback` frames:
/// two input buffers and two output buffers (the cushion its tap holds, and the callback and
/// block on their way), and half a block of margin.
fn bound(callback: usize) -> f64 {
    (2 * (callback + BLOCK as usize) + BLOCK as usize / 2) as f64
}

/// The most a Mic cue's average delay may move as the clocks drift: one input buffer and one
/// output buffer (QLab 5 manual p. 187).
fn swing(callback: usize) -> f64 {
    (callback + BLOCK as usize) as f64
}

/// Asserts `x`, a sine at `freq` Hz played through the master, never steps: no sample moves
/// from the one before by more than the sine can in a frame (a gap, a dropped or repeated
/// block would).
fn smooth(x: &[f32], freq: f64, what: &str) {
    let g = db_to_gain(MASTER_DB);
    let most = g * (2.0 * std::f64::consts::PI * freq / f64::from(RATE)) as f32 * 1.02 + 1e-4;
    for (i, w) in x.windows(2).enumerate() {
        let step = (w[1] - w[0]).abs();
        assert!(
            step <= most,
            "{what}: a step of {step} at sample {i} (at most {most})"
        );
    }
}

/// Asserts `x`, the counter channel played through the master, moves on by about one input frame
/// each frame: a dropped block jumps it ahead, a repeated one back.
fn counts(x: &[f32], what: &str) {
    let frame = db_to_gain(MASTER_DB) as f64 / COUNTER_SCALE;
    for (i, w) in x.windows(2).enumerate() {
        let step = f64::from(w[1] - w[0]) / frame;
        assert!(
            (0.5..=1.5).contains(&step),
            "{what}: the input moved {step} frames at sample {i}"
        );
    }
}

/// Different input and output devices: an input clock 100 or 2000 parts per million faster or
/// slower than the output's, for minutes, is followed by a resampling that holds the delay
/// steady: no gap, no dropped or repeated audio, a delay within the input's and output's
/// buffers that does not grow, and a sine through it with no step (QLab 5 manual p. 187).
/// A test for each clock: in one they held up the whole binary for minutes in a debug build.
fn drifts_without_a_click(ppm: i64) {
    for callback in [BLOCK as usize, 48, 160] {
        let what = format!("{ppm} ppm, input callbacks of {callback}");
        let mut r = Rig::new(vec![mic(1, Some(1), 2, 1)], |_, _| {});
        // Not a whole number of cycles in any callback or block, so a callback or block
        // dropped or written twice steps the sine.
        r.signal = Signal::SineAndCounter(210.0);
        r.clock.insert(DEVICE.to_owned(), (ppm, callback));
        go(&mut r.s);
        r.run(2 * SECOND);
        let start = r.s.channel(0).len();
        // Each 2 s: the most it lagged in any block, and how far behind it was on average
        // (what the drift moves; the lag within a cycle of the two callbacks swings by
        // a callback and a block whatever the drift).
        let (mut most, mut means) = (0.0f64, Vec::new());
        for _ in 0..90 {
            let mut sum = 0.0;
            for _ in 0..2 * SECOND / BLOCK {
                r.run(BLOCK);
                let d = delay(&r);
                assert!(d > 0.0, "{what}: ahead of its input");
                most = most.max(d);
                sum += d;
            }
            means.push(sum / (2 * SECOND / BLOCK) as f64);
        }
        r.inputs.advance(Duration::from_secs(2));
        r.settle();
        assert_eq!(r.state(1), CueState::Running, "{what}");
        smooth(&r.s.channel(0)[start..], 210.0, &what);
        counts(&r.s.channel(1)[start..], &what);
        // After the first 10 s, while the correction learns the drift.
        let settled = &means[5..];
        let high = settled.iter().copied().fold(f64::MIN, f64::max);
        let low = settled.iter().copied().fold(f64::MAX, f64::min);
        assert!(
            most <= bound(callback) && high - low <= swing(callback),
            "{what}: at most {most}, on average {low}..{high}"
        );
        // The last minute is no further behind than the minute before.
        let (before, last) = (&means[30..60], &means[60..]);
        let before_most = before.iter().copied().fold(f64::MIN, f64::max);
        let last_most = last.iter().copied().fold(f64::MIN, f64::max);
        assert!(
            last_most <= before_most + BLOCK as f64 / 2.0,
            "{what}: the delay grows: {before:?} then {last:?}"
        );
        assert!(
            !r.device_log()
                .iter()
                .any(|l| l.contains("dropped") || l.contains("repeated")),
            "{what}: {:?}",
            r.device_log()
        );
    }
}

#[test]
fn an_input_clock_a_little_faster_than_the_output_drifts_without_a_click() {
    drifts_without_a_click(100);
}

#[test]
fn an_input_clock_a_little_slower_than_the_output_drifts_without_a_click() {
    drifts_without_a_click(-100);
}

#[test]
fn an_input_clock_much_faster_than_the_output_drifts_without_a_click() {
    drifts_without_a_click(2_000);
}

#[test]
fn an_input_clock_much_slower_than_the_output_drifts_without_a_click() {
    drifts_without_a_click(-2_000);
}

/// An input patch edited while the cue plays: the cue moves to the new input at once and plays
/// on; undo moves it back.
#[test]
fn an_input_patch_edited_while_playing_moves_the_cue() {
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 2)], |_, _| {});
    r.plug(OTHER, 2);
    go(&mut r.s);
    r.run(SECOND / 2);
    steady(&r.tail(0, 256), heard(DEVICE, 1), "on the first input");
    r.set_fields(1, serde_json::json!({"input_patch": input_id(2)}));
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(OTHER, 1), "on the other input");
    r.set_fields(1, serde_json::json!({"first_channel": 1}));
    r.run(SECOND / 2);
    steady(&r.tail(0, 256), heard(OTHER, 0), "on its first channel");
    // The patch's own device changed: it follows.
    r.edit(Command::SetInputPatchProperty {
        id: input_id(2),
        property: openlab_core::InputPatchProperty::Device {
            value: InputDevice::Named {
                name: DEVICE.into(),
            },
        },
    });
    r.run(SECOND / 2);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "the patch's new device");
    assert_eq!(r.state(1), CueState::Running);
}

/// Show Mode: a Start cue fires a Mic cue as any cue.
#[test]
fn show_mode_narrow_window_overrides() {
    let start = cue(
        2,
        CueKind::Start {
            target: Some(id(1)),
        },
    );
    let mut r = Rig::new(vec![start, mic(1, Some(1), 1, 1)], |ws, _| {
        ws.show_mode = true;
    });
    go(&mut r.s);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "fired by the Start cue");
}

/// Create an input patch from the cue: the engine lists the input devices with their channels
/// (and tells every client when they change); a patch made on one plays the cue.
#[test]
fn create_an_input_patch_from_the_cue() {
    let mut r = Rig::new(vec![mic(1, None, 2, 1)], |ws, _| ws.input_patches.clear());
    let rid = r.s.request_id();
    let replies = r.s.send(ClientMessage::Request {
        id: rid,
        request: Request::ListInputDevices,
    });
    let listed = replies.iter().find_map(|m| match m {
        ServerMessage::Result {
            outcome:
                Outcome::Ok(OkBody {
                    data: Some(ResultData::InputDevices { devices, access }),
                    ..
                }),
            ..
        } => Some((devices.clone(), *access)),
        _ => None,
    });
    let (devices, access) = listed.expect("an input device list");
    assert_eq!(access, MicrophoneAccess::Granted);
    assert_eq!(
        devices,
        vec![InputDeviceEntry {
            name: DEVICE.into(),
            channels: 4,
            is_default: true,
        }]
    );
    r.take_out();
    r.plug(OTHER, 2);
    let told = r.take_out().into_iter().find_map(|m| match m {
        ServerMessage::InputDevices { devices, .. } => Some(devices),
        _ => None,
    });
    assert_eq!(
        told.map(|d| d
            .into_iter()
            .map(|e| (e.name, e.channels))
            .collect::<Vec<_>>()),
        Some(vec![(DEVICE.to_owned(), 4), (OTHER.to_owned(), 2)])
    );
    r.edit(Command::AddInputPatch {
        index: 0,
        patch: input_patch(3, OTHER),
    });
    r.set_fields(1, serde_json::json!({"input_patch": input_id(3)}));
    assert!(r.problems(1).is_empty(), "{:?}", r.problems(1));
    go(&mut r.s);
    r.run(SECOND / 2);
    steady(&r.tail(1, 256), heard(OTHER, 1), "the new patch's device");
}

/// The pre-show check lists a Mic cue whose input is not connected, with why, and a Mic cue
/// stopped by a lost input is in its warnings.
#[test]
fn the_preshow_check_lists_a_mic_cue_whose_input_cannot_be_read() {
    let mut r = Rig::new(
        vec![mic(1, Some(1), 1, 1), mic(2, Some(2), 1, 1)],
        |_, _| {},
    );
    let check = |r: &mut Rig| {
        let rid = r.s.request_id();
        let replies = r.s.send(ClientMessage::Request {
            id: rid,
            request: Request::PreshowCheck,
        });
        replies
            .into_iter()
            .find_map(|m| match m {
                ServerMessage::Result {
                    outcome:
                        Outcome::Ok(OkBody {
                            data: Some(ResultData::PreshowCheck(report)),
                            ..
                        }),
                    ..
                } => Some(*report),
                _ => None,
            })
            .expect("a pre-show report")
    };
    let report = check(&mut r);
    assert!(!report.ok);
    let broken: Vec<_> = report.broken_cues.iter().map(|c| c.cue).collect();
    assert_eq!(broken, vec![id(2)], "cue 2's input is not connected");
    assert!(matches!(
        report.broken_cues[0].problems.as_slice(),
        [openlab_core::protocol::WireProblem::InputUnavailable { .. }]
    ));
    let codes = |report: &openlab_core::protocol::PreshowReport| {
        report
            .system
            .iter()
            .filter_map(|w| match w {
                openlab_core::protocol::WireWarning::Notice { code, device, .. } => {
                    Some((code.clone(), device.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        codes(&report),
        vec![("input_missing".to_owned(), Some(OTHER.to_owned()))]
    );
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    r.run(SECOND / 4);
    r.unplug(DEVICE);
    r.run(SECOND / 4);
    let report = check(&mut r);
    assert_eq!(
        codes(&report),
        vec![
            ("input_missing".to_owned(), Some(OTHER.to_owned())),
            ("input_missing".to_owned(), Some(DEVICE.to_owned())),
        ]
    );
    // Access refused: Warnings says where to change it.
    r.inputs.set_access(MicAccess::Denied);
    r.plug(DEVICE, 4);
    r.inputs.advance(Duration::from_secs(5));
    r.settle();
    let report = check(&mut r);
    assert!(
        codes(&report)
            .iter()
            .any(|(c, d)| c == "microphone_denied" && d.as_deref() == Some(DEVICE)),
        "{:?}",
        report.system
    );
}

/// A new workspace gets one input patch per input device, named after it.
#[test]
fn a_new_workspace_gets_one_input_patch_per_input_device() {
    let mut r = Rig::new(vec![], |_, _| {});
    r.plug(OTHER, 2);
    let doc =
        r.s.open_doc(openlab_engine::control::DocSource::New)
            .unwrap();
    let ws = r.s.control().doc(doc).unwrap().workspace();
    let patches: Vec<(&str, &InputDevice)> = ws
        .input_patches
        .iter()
        .map(|p| (p.name.as_str(), &p.device))
        .collect();
    assert_eq!(
        patches,
        [
            (
                DEVICE,
                &InputDevice::Named {
                    name: DEVICE.into()
                }
            ),
            (OTHER, &InputDevice::Named { name: OTHER.into() }),
        ]
    );
}

/// A Mic cue of the most channels a cue takes, on the mixer an output device plays through,
/// plays (the model and the mixer agree on how wide a voice can be).
#[test]
fn a_mic_cue_of_the_most_channels_plays() {
    let most = openlab_core::MAX_MIC_CHANNELS;
    let mixer = openlab_engine::host::device_mixer_config(RATE, 2);
    let mut r = Rig::with_mixer(vec![mic(1, Some(1), most, 1)], mixer, |_, inputs| {
        inputs.plug(DEVICE, most);
    });
    r.devices.insert(DEVICE.to_owned(), most);
    assert!(r.problems(1).is_empty(), "{:?}", r.problems(1));
    go(&mut r.s);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "output 1: input 1");
    steady(&r.tail(1, 256), heard(DEVICE, 1), "output 2: input 2");
}

/// Unplugged input device: one device list that misses the input (a host busy reconfiguring
/// it), or a list that cannot be read, while the input still calls back, stops nothing; missing
/// from two lists in a row is a loss.
#[test]
fn unplugged_input_device_needs_two_missed_lists() {
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, _| {});
    go(&mut r.s);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    r.inputs.hide_from_surveys(DEVICE, 1);
    r.settle();
    r.run(SECOND / 4);
    assert_eq!(r.state(1), CueState::Running, "one list missed it");
    steady(&r.tail(0, 256), heard(DEVICE, 0), "plays on");
    r.inputs.fail_surveys(1);
    r.settle();
    r.run(SECOND / 4);
    assert_eq!(
        r.state(1),
        CueState::Running,
        "a list that failed is no news"
    );
    steady(&r.tail(0, 256), heard(DEVICE, 0), "plays on");
    // A list now sees it again: the count of misses starts over.
    r.inputs.advance(Duration::from_secs(1));
    r.settle();
    r.run(SECOND / 4);
    r.inputs.hide_from_surveys(DEVICE, 2);
    r.settle();
    r.run(SECOND / 4);
    assert_eq!(r.state(1), CueState::Running, "missed once");
    r.inputs.advance(Duration::from_secs(1));
    r.settle();
    r.run(SECOND / 4);
    assert!(r.s.control().engine().is_lost(id(1)), "missed twice: lost");
}

/// A device that stays listed while no open of it succeeds is tried with the output devices'
/// backoff (up to 4 s apart), each try logged once: whatever the open says, and with one more try at
/// the next list if it says that the device is not there. It is back within that time of opening
/// again.
#[test]
fn an_input_that_is_listed_and_does_not_open_is_tried_with_the_backoff() {
    for (kind, tries) in [
        (openlab_audio::OpenErrorKind::NotFound, 10),
        (openlab_audio::OpenErrorKind::Busy, 9),
    ] {
        let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, inputs| {
            inputs.fail_opens(DEVICE, Some(kind));
        });
        // Tried at 0, 0.25, 0.75, 1.75, 3.75, 7.75 s, then every 4 s.
        for _ in 0..200 {
            r.inputs.advance(Duration::from_millis(100));
            r.settle();
        }
        let opens = r.inputs.opens();
        assert!(
            (tries - 1..=tries).contains(&opens),
            "{kind:?}: {opens} opens in 20 s"
        );
        let logged = r.device_log();
        let logged = logged.iter().filter(|l| l.contains("could not be opened"));
        assert_eq!(logged.count() as u64, opens, "{kind:?}");
        r.inputs.fail_opens(DEVICE, None);
        for _ in 0..41 {
            r.inputs.advance(Duration::from_millis(100));
            r.settle();
        }
        assert!(r.inputs.is_open(DEVICE), "{kind:?}: still not open");
    }
}

/// The one more try at the next list is had again once a list has lacked the device, and once it has
/// opened and is lost.
#[test]
fn an_input_no_open_finds_is_tried_at_once_again_after_it_was_away() {
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, inputs| {
        inputs.fail_opens(DEVICE, Some(openlab_audio::OpenErrorKind::NotFound));
    });
    // How many opens in the next `ms`; the virtual inputs are listed at each step.
    let opens = |r: &mut Rig, ms: u32| {
        let before = r.inputs.opens();
        for _ in 0..ms / 50 {
            r.inputs.advance(Duration::from_millis(50));
            r.settle();
        }
        r.inputs.opens() - before
    };
    opens(&mut r, 10_000);
    for away in 1..=3 {
        r.unplug(DEVICE);
        assert_eq!(opens(&mut r, 1_000), 0, "away {away}");
        let before = r.inputs.opens();
        r.plug(DEVICE, 4);
        opens(&mut r, 200);
        let tries = r.inputs.opens() - before;
        assert_eq!(tries, 2, "back {away}: at once, and at the next list");
        opens(&mut r, 10_000);
    }
    r.inputs.fail_opens(DEVICE, None);
    opens(&mut r, 4_100);
    // Up long enough for the backoff to start over.
    for _ in 0..120 {
        assert!(r.inputs.write(DEVICE, &[0.0; 256]), "open");
        opens(&mut r, 50);
    }
    // Lost, though every list names it.
    r.inputs
        .fail_opens(DEVICE, Some(openlab_audio::OpenErrorKind::NotFound));
    r.inputs.unplug(DEVICE);
    r.plug(DEVICE, 4);
    let tries = opens(&mut r, 600);
    assert_eq!(tries, 2, "lost: after the first wait, and at the next list");
}

/// However long it was away, an input that comes back and is busy at its first open, as real
/// interfaces are for a moment, is tried again as quickly as one just lost.
#[test]
fn an_input_back_and_busy_at_first_is_open_a_moment_later_however_long_it_was_away() {
    for away in [1, 3, 10, 60] {
        let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, _| {});
        r.inputs.advance(Duration::from_secs(1));
        r.unplug(DEVICE);
        for _ in 0..away * 20 {
            r.inputs.advance(Duration::from_millis(50));
            r.settle();
        }
        r.inputs
            .fail_opens(DEVICE, Some(openlab_audio::OpenErrorKind::Busy));
        r.plug(DEVICE, 4);
        assert!(!r.inputs.is_open(DEVICE));
        r.inputs.fail_opens(DEVICE, None);
        let mut silent = 0;
        while !r.inputs.is_open(DEVICE) {
            r.inputs.advance(Duration::from_millis(50));
            r.settle();
            silent += 50;
        }
        assert!(silent <= 300, "{away} s away: silent for {silent} ms more");
    }
}

/// Different input and output devices: the output device comes back with buffers four times
/// the input's: the Mic cue started after plays without gaps (its ring holds enough for the
/// output's larger blocks).
#[test]
fn different_input_and_output_devices_with_larger_output_buffers() {
    use crate::show::device::{DeviceShow, listed};
    const DEV: &str = "fake:1";
    const DEV_NAME: &str = "Fake 1";
    let inputs = VirtualInputs::default();
    inputs.plug(DEVICE, 1);
    let mut ws = workspace(vec![mic(1, Some(1), 1, 1)]);
    ws.input_patches = vec![input_patch(1, DEVICE)];
    let mut c = openlab_engine::control::ControlConfig::new(RATE, BLOCK);
    c.seed = 7;
    c.watch.mode = openlab_engine::control::watch::WatchMode::Manual;
    let mut machine = openlab_core::MachineSettings::default();
    machine
        .set_patch_mapping(
            ws.id,
            patch_id(),
            openlab_core::PatchMapping {
                device: DEV_NAME.into(),
                channels: vec![0, 1],
                system: false,
            },
        )
        .unwrap();
    c.machine = machine;
    c.mixer_patches = 2;
    c.inputs = InputConfig::Virtual(inputs.clone());
    let mut s = DeviceShow::new(ws, vec![listed(DEV, DEV_NAME, 2)], c);
    s.wait_until(|c| c.inputs_settled());
    // The output device comes back with four times the buffer.
    s.fake.unplug(DEV, true);
    s.settle_devices();
    s.fake.set_block(4 * BLOCK as u32);
    s.fake.plug(listed(DEV, DEV_NAME, 2));
    s.wait_wall(Duration::from_secs(1), 2);
    assert_eq!(s.control().block_frames(), 4 * BLOCK);
    s.wait_until(|c| c.inputs_settled());
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    // Each output block, four input callbacks of the old block.
    let callback = vec![level(DEVICE, 0); BLOCK as usize];
    for _ in 0..(SECOND / (4 * BLOCK)) {
        for _ in 0..4 {
            assert!(inputs.write(DEVICE, &callback));
        }
        s.step();
    }
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    let out = s.channel(0);
    steady(
        &out[out.len() - SECOND as usize / 2..],
        heard(DEVICE, 0),
        "no gaps",
    );
}

/// A Mic cue paused for a long while and resumed plays its input as it is then, as late as
/// before it paused: its ring does not keep what came in while it was paused, and nothing is
/// told as dropped.
#[test]
fn a_paused_mic_cue_resumes_with_its_input_as_it_is_then() {
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 1)], |_, _| {});
    r.signal = Signal::SineAndCounter(200.0);
    go(&mut r.s);
    r.run(SECOND);
    let before = delay(&r);
    r.s.transport(TransportAction::Pause { cue: id(1) });
    r.run(10 * SECOND);
    assert_eq!(r.state(1), CueState::Paused);
    r.s.transport(TransportAction::ResumeAll);
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    let after = delay(&r);
    assert!(
        after <= before + BLOCK as f64,
        "{before} frames late before the pause, {after} after"
    );
    r.inputs.advance(Duration::from_secs(2));
    r.settle();
    assert!(
        !r.device_log().iter().any(|l| l.contains("dropped")),
        "{:?}",
        r.device_log()
    );
}

/// Different input and output devices: an output device at another rate than the input's
/// plays the Mic cue resampled to its rate (QLab 5 manual p. 187): at the input's pitch,
/// smooth, with nothing dropped or repeated, and no later after a minute of an input clock that
/// runs fast than at the start.
#[test]
fn different_input_and_output_devices_at_different_rates() {
    use crate::show::device::{DeviceShow, listed, listed_at};
    const OTHER_RATE: u32 = RATE * 3 / 2;
    let inputs = VirtualInputs::default();
    inputs.plug(DEVICE, 2);
    let mut ws = workspace(vec![mic(1, Some(1), 2, 1)]);
    ws.input_patches = vec![input_patch(1, DEVICE)];
    let mut c = openlab_engine::control::ControlConfig::new(RATE, BLOCK);
    c.seed = 7;
    c.watch.mode = openlab_engine::control::watch::WatchMode::Manual;
    let mut machine = openlab_core::MachineSettings::default();
    machine
        .set_patch_mapping(
            ws.id,
            patch_id(),
            openlab_core::PatchMapping {
                device: "Fake 2".into(),
                channels: vec![0, 1],
                system: false,
            },
        )
        .unwrap();
    c.machine = machine;
    c.mixer_patches = 2;
    c.inputs = InputConfig::Virtual(inputs.clone());
    let mut s = DeviceShow::new(
        ws,
        vec![
            listed("fake:1", "Fake 1", 2),
            listed_at("fake:2", "Fake 2", 2, OTHER_RATE),
        ],
        c,
    );
    s.wait_output("Fake 2");
    s.wait_until(|c| c.inputs_settled());
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    let freq = 200.0;
    let g = db_to_gain(MASTER_DB);
    // The input's clock is 300 parts per million fast. Channel 1 is a sine, channel 2 counts the
    // input's frames: what plays shows how far behind the output is.
    let (mut written, mut due) = (0u64, 0.0f64);
    let mut means = Vec::new();
    for _ in 0..30 {
        let (mut sum, blocks) = (0.0, 2 * SECOND / BLOCK);
        for _ in 0..blocks {
            due += BLOCK as f64 * (1.0 + 300.0 / 1e6);
            while due >= BLOCK as f64 {
                due -= BLOCK as f64;
                let callback: Vec<f32> = (written..written + BLOCK)
                    .flat_map(|n| {
                        let t = n as f64 / f64::from(RATE);
                        let sine = (2.0 * std::f64::consts::PI * freq * t).sin() as f32;
                        [sine, (n as f64 / COUNTER_SCALE) as f32]
                    })
                    .collect();
                assert!(inputs.write(DEVICE, &callback));
                written += BLOCK;
            }
            s.step();
            let newest = s.device_channel("fake:2", 1).last().copied().unwrap_or(0.0);
            sum += written as f64 - f64::from(newest / g) * COUNTER_SCALE;
        }
        means.push(sum / blocks as f64);
    }
    // The first 10 s are the correction learning the drift.
    let settled = &means[5..];
    let high = settled.iter().copied().fold(f64::MIN, f64::max);
    let low = settled.iter().copied().fold(f64::MAX, f64::min);
    let block = BLOCK as usize;
    assert!(
        low > 0.0 && high <= bound(block) && high - low <= swing(block),
        "{means:?}"
    );
    assert_eq!(s.control().engine().state(id(1)), CueState::Running);
    let out = s.device_channel("fake:2", 0);
    let last = &out[out.len() - OTHER_RATE as usize..];
    // The input's pitch: 200 Hz is 400 zero crossings a second.
    let crossings = last
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count();
    assert!(crossings.abs_diff(400) <= 2, "{crossings} crossings");
    let most = g * (2.0 * std::f64::consts::PI * freq / f64::from(OTHER_RATE)) as f32 * 1.02;
    for w in last.windows(2) {
        assert!(
            (w[1] - w[0]).abs() <= most + 1e-4,
            "a step of {}",
            (w[1] - w[0]).abs()
        );
    }
    assert!(last.iter().fold(0.0f32, |a, v| a.max(*v)) > g * 0.99);
    // The input's counts are logged as the input thread surveys its devices.
    inputs.advance(Duration::from_secs(2));
    s.wait_until(|c| c.inputs_settled());
    s.step();
    let log: Vec<String> = s
        .control()
        .show_log()
        .tail(500)
        .into_iter()
        .map(|e| e.message)
        .collect();
    assert!(
        !log.iter()
            .any(|l| l.contains("frames dropped") || l.contains("Mic cues can follow")),
        "{log:?}"
    );
}

/// Different input and output devices: an input that delivers nothing for a moment leaves its
/// Mic cue silent for that moment; that is no slow disk (the disk-health warning stays down).
#[test]
fn a_starved_input_is_not_a_slow_disk() {
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, _| {});
    go(&mut r.s);
    r.run(SECOND / 2);
    let channels = r.devices.remove(DEVICE).unwrap();
    r.run(SECOND / 2);
    r.devices.insert(DEVICE.to_owned(), channels);
    r.run(2 * SECOND);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 0), "plays again");
    let log = r.s.control().show_log().tail(500);
    assert!(
        !log.iter()
            .any(|e| e.message.contains("disk reads are falling behind")),
        "{:?}",
        log.iter().map(|e| &e.message).collect::<Vec<_>>()
    );
}

/// #786, flow 9: a Mic cue plays its input through its effects, live; stopped, they ring on while
/// its input is let go.
#[test]
fn a_mic_cue_plays_through_its_effects_and_they_ring_when_it_stops() {
    let c = with_effects(mic(1, Some(1), 2, 1), &[trim(1, -6.0), echo(2, 1600, 0.0)]);
    let mut r = Rig::new(vec![c], |_, _| {});
    // Its chain is made ahead: it needs none built now.
    r.run(BLOCK * 2);
    r.s.control_mut().hold_chains(true);
    go(&mut r.s);
    let half = db_to_gain(-6.0);
    r.run(1024);
    assert_level(&r.tail(0, 256), heard(DEVICE, 0) * half, 0.002, "it alone");
    r.s.control_mut().hold_chains(false);
    r.run(SECOND);
    for ch in 0..2 {
        let want = heard(DEVICE, ch) * half;
        assert_level(&r.tail(ch, 512), want * 2.0, 0.002, "it and its echo");
    }
    r.s.transport(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    r.run(1200);
    assert_eq!(r.state(1), CueState::Idle);
    assert!(r.s.control().engine().is_tailing(id(1)));
    assert_level(&r.tail(0, 512), heard(DEVICE, 0) * half, 0.002, "its echo");
    assert_eq!(r.s.control().live_voices(), 0, "the input is let go");
    r.run(SECOND);
    silent(&r.tail(0, 512), "over");
    assert!(r.s.control().is_idle());
}

/// A Mic cue auditioned (PB-09) is heard on the audition patch alone, also once it reads another
/// channel; its input unplugged, the audition ends and is not left paused.
#[test]
fn a_mic_cue_auditions_on_the_audition_patch_and_ends_with_its_input() {
    let phones = openlab_core::PatchId(uuid::Uuid::from_u128(0x77));
    let setup = |ws: &mut Workspace, _: &VirtualInputs| {
        let mut patch = ws.patches[0].clone();
        patch.id = phones;
        ws.patches.push(patch);
        ws.settings.audition.audio = openlab_core::AuditionOutput::Patch(phones);
    };
    let mut r = Rig::at_with(RATE, BLOCK, vec![mic(1, Some(1), 1, 1)], setup, |c| {
        let ws = openlab_core::WorkspaceId(uuid::Uuid::from_u128(1));
        let mapping = openlab_core::PatchMapping {
            device: "Offline".into(),
            channels: vec![1, 0],
            system: false,
        };
        c.machine.set_patch_mapping(ws, phones, mapping).unwrap();
    });
    r.s.transport(TransportAction::Start {
        cue: id(1),
        audition: true,
    });
    r.run(1600);
    steady(&r.tail(1, 400), heard(DEVICE, 0), "the phones");
    r.set_fields(1, serde_json::json!({ "first_channel": 2 }));
    r.run(2400);
    steady(
        &r.tail(1, 400),
        heard(DEVICE, 1),
        "the phones, another channel",
    );
    r.take_out();
    r.unplug(DEVICE);
    r.run(1600);
    let told = r.take_out();
    assert!(warnings(&told).iter().any(|w| matches!(w,
        openlab_core::protocol::WireWarning::Notice { code, .. } if code == "audition_failed")));
    let engine = r.s.control().engine();
    assert_eq!(engine.auditioning().count(), 0);
    assert_ne!(engine.shown_state(id(1)), CueState::Paused);
    silent(&r.tail(1, 400), "the phones, unplugged");
    silent(&r.s.channel(0), "the house");
}

/// Forty Mic cues auditioned on one input, more taps than it has for all: a Mic cue of the show
/// still gets its own and is heard.
#[test]
fn auditioned_mic_cues_leave_the_show_its_taps() {
    let cues = (1..=41).map(|n| mic(n, Some(1), 1, 1)).collect();
    let mixer = openlab_audio::MixerConfig {
        max_voices: 64,
        ..mixer_config()
    };
    let mut r = Rig::with_mixer(cues, mixer, |ws, _| {
        ws.settings.audition.audio = openlab_core::AuditionOutput::None;
    });
    for n in 1..=40 {
        let (cue, audition) = (id(n), true);
        (r.s).transport(TransportAction::Start { cue, audition });
        r.run(BLOCK);
    }
    let (cue, audition) = (id(41), false);
    (r.s).transport(TransportAction::Start { cue, audition });
    r.run(1600);
    assert_eq!(r.state(41), CueState::Running);
    steady(&r.tail(0, 400), heard(DEVICE, 0), "the show's Mic cue");
}
