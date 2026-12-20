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

const DEVICE: &str = "USB Interface";
const OTHER: &str = "Desk Inputs";
/// Each channel of [`DEVICE`] carries a steady level of its own; [`OTHER`]'s are these halved.
const DC: [f32; 4] = [0.1, 0.2, 0.4, 0.8];
const MASTER_DB: f64 = -6.0;

fn input_id(n: u128) -> InputPatchId {
    InputPatchId(Uuid::from_u128(0x1A00 + n))
}

fn input_patch(n: u128, device: &str) -> InputPatch {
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
fn mic(n: u128, input: Option<u128>, channels: u16, first: u16) -> Cue {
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
        },
    )
}

/// What device `device`'s channel `ch` carries.
fn level(device: &str, ch: usize) -> f32 {
    let dc = DC.get(ch).copied().unwrap_or(0.0);
    if device == OTHER { dc / 2.0 } else { dc }
}

/// An offline show with the virtual inputs `inputs`, fed each block before it renders.
struct Rig {
    s: OfflineShow,
    inputs: VirtualInputs,
    /// Plugged devices and their channels.
    devices: BTreeMap<String, u16>,
    /// Input frames per output block, per device: more or fewer than the block is a clock that
    /// runs fast or slow.
    pace: BTreeMap<String, usize>,
    /// Frames each device has delivered.
    written: BTreeMap<String, u64>,
    /// Each frame is its index (/ 2^20) instead of the steady levels: for the delay.
    counter: bool,
    /// What was broadcast while it ran, taken as it goes (as a client reads it).
    out: Vec<ServerMessage>,
}

impl Rig {
    /// `cues`, with input patch 1 on [`DEVICE`] (4 channels, plugged) and 2 on [`OTHER`] (not
    /// plugged), after `setup`; the inputs are surveyed and every wanted one is open.
    fn new(cues: Vec<Cue>, setup: impl FnOnce(&mut Workspace, &VirtualInputs)) -> Self {
        Self::with_mixer(cues, mixer_config(), setup)
    }

    /// [`Self::new`] on a mixer made with `mixer`.
    fn with_mixer(
        cues: Vec<Cue>,
        mixer: openlab_audio::MixerConfig,
        setup: impl FnOnce(&mut Workspace, &VirtualInputs),
    ) -> Self {
        let inputs = VirtualInputs::default();
        inputs.plug(DEVICE, 4);
        let mut ws = workspace(cues);
        ws.input_patches = vec![input_patch(1, DEVICE), input_patch(2, OTHER)];
        setup(&mut ws, &inputs);
        let mut c = config(&ws);
        c.inputs = InputConfig::Virtual(inputs.clone());
        let mut s = OfflineShow::new(ws, mixer, c).unwrap();
        s.settle_media();
        let mut rig = Rig {
            s,
            inputs,
            devices: BTreeMap::from([(DEVICE.to_owned(), 4)]),
            pace: BTreeMap::new(),
            written: BTreeMap::new(),
            counter: false,
            out: Vec::new(),
        };
        rig.settle();
        rig
    }

    fn settle(&mut self) {
        assert!(self.s.wait_for(|c| c.inputs_settled()), "the input thread");
    }

    fn plug(&mut self, name: &str, channels: u16) {
        self.inputs.plug(name, channels);
        self.devices.insert(name.to_owned(), channels);
        self.settle();
    }

    fn unplug(&mut self, name: &str) {
        self.inputs.unplug(name);
        self.devices.remove(name);
        self.settle();
    }

    /// Renders `frames` (whole blocks), each block's input delivered by every open device first.
    fn run(&mut self, frames: u64) {
        let until = self.s.rendered() + frames;
        while self.s.rendered() < until {
            for (name, &channels) in &self.devices {
                let n = self.pace.get(name).copied().unwrap_or(BLOCK as usize);
                let from = self.written.get(name).copied().unwrap_or(0);
                let width = usize::from(channels);
                let block: Vec<f32> = (0..n * width)
                    .map(|k| {
                        let (frame, ch) = (k / width, k % width);
                        if self.counter {
                            (from + frame as u64) as f32 / (1 << 20) as f32
                        } else {
                            level(name, ch)
                        }
                    })
                    .collect();
                if self.inputs.write(name, &block) {
                    *self.written.entry(name.clone()).or_default() += n as u64;
                }
            }
            self.s.step();
            let out = self.s.take_outbound();
            self.out.extend(out);
        }
    }

    /// What was broadcast since the last call.
    fn take_out(&mut self) -> Vec<ServerMessage> {
        let out = self.s.take_outbound();
        self.out.extend(out);
        std::mem::take(&mut self.out)
    }

    fn state(&self, n: u128) -> CueState {
        self.s.control().engine().state(id(n))
    }

    fn problems(&self, n: u128) -> Vec<CueProblem> {
        self.s.control().engine().problems(id(n)).to_vec()
    }

    /// The last `frames` of output channel `ch`.
    fn tail(&self, ch: usize, frames: usize) -> Vec<f32> {
        let all = self.s.channel(ch);
        all[all.len().saturating_sub(frames)..].to_vec()
    }

    fn edit(&mut self, command: Command) {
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
    r.s.transport(TransportAction::Go { list: list_id() });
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
        },
    );
    fade.number = Some("2".into());
    let mut r = Rig::new(vec![mic(1, Some(1), 2, 3), fade], |_, _| {});
    let playing = |r: &mut Rig| {
        r.s.transport(TransportAction::Start { cue: id(1) });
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
    r.s.transport(TransportAction::Panic);
    r.run(SECOND);
    assert_eq!(r.state(1), CueState::Idle, "panicked");
    silent(&r.tail(0, 1024), "after Panic");

    playing(&mut r);
    r.s.transport(TransportAction::Start { cue: id(2) });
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
    r.s.transport(TransportAction::Start { cue: id(1) });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    r.run(SECOND);
    assert_eq!(r.state(1), CueState::Idle, "its duration ended it");
    let out = r.s.channel(0);
    let sounded = out[at as usize..]
        .iter()
        .filter(|v| (**v - heard(DEVICE, 2)).abs() < 1e-4)
        .count() as u64;
    assert!(
        sounded.abs_diff(SECOND) <= BLOCK,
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
    r.s.transport(TransportAction::Start { cue: id(1) });
    r.s.transport(TransportAction::Start { cue: id(2) });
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
    r.s.transport(TransportAction::Start { cue: id(1) });
    r.s.transport(TransportAction::Start { cue: id(2) });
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
    r.s.transport(TransportAction::Start { cue: id(1) });
    r.run(SECOND / 2);
    assert_eq!(r.state(1), CueState::Running);
    steady(&r.tail(0, 256), heard(DEVICE, 1), "GO plays it again");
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

/// Different input and output devices: an input clock faster or slower than the output's for a
/// long stretch never builds up delay (at most one input buffer and one output buffer, as
/// QLab 5 bounds it), what is dropped is logged, and a stalled input is silence and a
/// warning, never a hang of the output.
#[test]
fn different_input_and_output_devices() {
    let mut r = Rig::new(vec![mic(1, Some(1), 1, 1)], |_, _| {});
    r.counter = true;
    go(&mut r.s);
    r.run(SECOND / 2);
    let block = BLOCK;
    // How far behind its input the output plays now: input frames written less the frame
    // index output 1 plays (the counter, through the master).
    // How far behind its input the output plays now: input frames written less the newest
    // frame index output 1 played in the last block (the counter, through the master; a slow
    // input leaves the end of a block silent when it runs dry).
    let delay = |r: &Rig| {
        let newest = r.tail(0, BLOCK as usize).into_iter().fold(0.0f32, f32::max);
        let played = f64::from(newest / db_to_gain(MASTER_DB)) * f64::from(1u32 << 20);
        r.written[DEVICE] as f64 - played
    };
    for (pace, what) in [(BLOCK as usize + 3, "fast"), (BLOCK as usize - 3, "slow")] {
        r.pace.insert(DEVICE.to_owned(), pace);
        for _ in 0..20 {
            r.run(2 * SECOND);
            // The input thread's clock keeps up with the audio (its counts are logged on each
            // survey).
            r.inputs.advance(Duration::from_secs(2));
            r.settle();
            let d = delay(&r);
            // One input callback and one output block, and the block being played.
            assert!(
                d >= 0.0 && d <= (3 * block + pace as u64) as f64,
                "{what} input: {d} frames behind"
            );
            assert_eq!(r.state(1), CueState::Running);
        }
    }
    assert!(
        r.device_log().iter().any(|l| l.contains("dropped")),
        "{:?}",
        r.device_log()
    );
    // Stalled: no callbacks for long enough is a loss; the output goes on.
    r.devices.clear();
    let before = r.s.rendered();
    r.inputs.advance(Duration::from_secs(4));
    r.run(SECOND);
    assert_eq!(r.s.rendered(), before + SECOND, "the output renders on");
    assert!(r.s.control().engine().is_lost(id(1)));
    assert!(
        r.device_log()
            .iter()
            .any(|l| l.contains("stopped delivering audio")),
        "{:?}",
        r.device_log()
    );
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
    r.s.transport(TransportAction::Start { cue: id(1) });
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
    assert_eq!(r.state(1), CueState::Running, "a list that failed is no news");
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
    s.transport(TransportAction::Start { cue: id(1) });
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
