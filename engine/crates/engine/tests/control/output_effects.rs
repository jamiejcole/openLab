// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Effects on the outputs of an audio patch (AUD-16): what plays through a cue output or a device
//! output goes through one chain, alone or as a pair, through the control loop and rendered
//! offline or on the stand-in devices.

use std::time::Duration;

use openlab_core::protocol::{ClientMessage, Outcome, ServerMessage, TransportAction, WireWarning};
use openlab_core::{Command, DeviceInfo, PatchId, PatchMapping, Workspace, load_show, save_show};
use openlab_engine::control::offline::OfflineShow;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::devices::{
    DEV, DEV_NAME, DEV2, DEV2_NAME, RATE2, device_show, map_patch, set_buffer, two_device_show_of,
    two_patch_show_of, unplug,
};
use crate::show::device::{DeviceShow, listed, listed_at};
use crate::show::*;

/// The mixer's de-zipper at [`RATE`] (5 ms).
const DEZIP: usize = 40;

/// What an offline show and one on the stand-in devices are both sent.
trait Client {
    fn say(&mut self, message: ClientMessage) -> Vec<ServerMessage>;
    fn next_id(&mut self) -> openlab_core::protocol::RequestId;
}

impl Client for OfflineShow {
    fn say(&mut self, message: ClientMessage) -> Vec<ServerMessage> {
        self.send(message)
    }
    fn next_id(&mut self) -> openlab_core::protocol::RequestId {
        self.request_id()
    }
}

impl Client for DeviceShow {
    fn say(&mut self, message: ClientMessage) -> Vec<ServerMessage> {
        self.send(message)
    }
    fn next_id(&mut self) -> openlab_core::protocol::RequestId {
        self.request_id()
    }
}

fn accepted(replies: &[ServerMessage]) -> bool {
    let ok = |m: &ServerMessage| {
        matches!(
            m,
            ServerMessage::Result {
                outcome: Outcome::Ok(_),
                ..
            }
        )
    };
    replies.iter().any(ok)
}

/// Sends a property of patch `patch` as a client does; whether it was accepted.
fn try_set(s: &mut impl Client, patch: PatchId, property: Value) -> bool {
    let command = json!({ "type": "set_patch_property", "id": patch, "property": property });
    let command: Command = serde_json::from_value(command).unwrap();
    let id = s.next_id();
    let replies = s.say(ClientMessage::Command {
        id,
        command: Box::new(command),
        coalesce: None,
    });
    accepted(&replies)
}

#[track_caller]
fn set(s: &mut impl Client, property: Value) {
    assert!(try_set(s, patch_id(), property.clone()), "{property}");
}

fn cue_output(n: usize) -> Value {
    json!({ "type": "output", "output": n })
}

fn device_output(n: usize) -> Value {
    json!({ "type": "device_output", "device_output": n })
}

fn effects(at: &Value, list: &[Value]) -> Value {
    json!({ "type": "effects", "at": at, "value": list })
}

fn channels(at: &Value, count: u8) -> Value {
    json!({ "type": "channels", "at": at, "value": count })
}

fn change(at: &Value, edit: Value) -> Value {
    json!({ "type": "edit_effects", "at": at, "edit": edit })
}

fn uid(n: u128) -> Value {
    json!(Uuid::from_u128(n))
}

/// The notices in force about the effects of a patch's outputs.
fn in_force(warnings: &[WireWarning]) -> Vec<(String, PatchId)> {
    (warnings.iter())
        .filter_map(|w| match w {
            WireWarning::Notice {
                code,
                patch: Some(patch),
                ..
            } if code.starts_with("effect") => Some((code.clone(), *patch)),
            _ => None,
        })
        .collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
}

/// Two seconds of noise, the same every time.
fn noise() -> Vec<f32> {
    let mut x = 1u32;
    let next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * 0.4
    };
    std::iter::repeat_with(next).take(16_000).collect()
}

/// Checklist 13: reverb on cue output 1, two cues through it share it; both stop, it rings on; the
/// output muted, it is silent at once.
#[test]
fn flow_13_output_effect_is_shared_rings_on_and_is_silent_when_muted() {
    for at in [cue_output(0), device_output(0)] {
        let sound = wav(&noise());
        let mut s = show(workspace(vec![audio(1, &sound, 0), audio(2, &sound, 0)]));
        let reverb = effect(9, "reverb", json!({ "decay": 3.0, "mix": 60.0 }));
        set(&mut s, effects(&at, &[reverb]));
        s.run(200);
        let one_chain = s.control().mixer().effects_cost();
        assert!(one_chain > 0);
        start(&mut s, 1);
        start(&mut s, 2);
        s.run(4000);
        let mixer = s.control().mixer();
        assert_eq!(mixer.effects_cost(), one_chain, "shared, not one a cue");
        for n in [1, 2] {
            s.transport(TransportAction::Stop {
                cue: id(n),
                fade_out: None,
            });
        }
        s.run(BLOCK * 4);
        assert!(s.control().is_idle(), "the cues are over: {at}");
        s.take_outbound();
        let from = s.channel(0).len();
        s.run(2000);
        let x = s.channel(0);
        assert!(rms(&x[from..]) > 0.005, "{at} rings: {}", rms(&x[from..]));
        let meters = s.take_outbound().iter().any(
            |m| matches!(m, ServerMessage::Meters { outputs, .. } if outputs[0].peaks[0] > 0.0),
        );
        assert!(meters, "its meter shows it: {at}");
        // Muted, on the sample the edit is heard from and over the de-zipper.
        let muted = s.now() as usize;
        let mute = if at == cue_output(0) {
            json!({ "type": "output_mute", "output": 0, "value": true })
        } else {
            json!({ "type": "device_output_mute", "device_output": 0, "value": true })
        };
        set(&mut s, mute);
        s.run(2000);
        let x = s.channel(0);
        assert!(x[muted + DEZIP..].iter().all(|v| *v == 0.0), "{at}");
        assert!(largest_step(&x[muted - 50..]) < 0.2);
    }
}

/// Checklist 14: output 1 set to two channels, outputs 1 and 2 go through its effects together; the
/// last output cannot be paired.
#[test]
fn flow_14_a_pair_is_processed_together_and_the_last_output_has_none() {
    for at in [cue_output, device_output] {
        let mut s = show(workspace(vec![audio(1, &wav(&noise()), 0)]));
        let reverb = effect(9, "reverb", json!({ "mix": 50.0 }));
        set(&mut s, effects(&at(0), &[reverb]));
        // The second output's own are kept, and not used while it is the second of a pair.
        set(&mut s, effects(&at(1), &[trim(8, -24.0)]));
        start(&mut s, 1);
        s.run(4000);
        assert!(s.channel(1).iter().all(|x| *x == 0.0), "each on its own");
        set(&mut s, channels(&at(0), 2));
        s.run(4000);
        let x = s.channel(1);
        assert!(rms(&x[6000..]) > 0.005, "{}", rms(&x[6000..]));
        assert!(largest_step(&s.channel(0)[..]) < 0.9);
        set(&mut s, channels(&at(0), 1));
        s.run(BLOCK * 4);
        let from = s.channel(1).len();
        s.run(1000);
        assert!(s.channel(1)[from..].iter().all(|x| x.abs() < 1e-3));
        assert_eq!(in_force(&s.control().snapshot().warnings), []);
    }
    let mut s = show(workspace(vec![]));
    assert!(!try_set(&mut s, patch_id(), channels(&cue_output(1), 2)));
    assert!(!try_set(
        &mut s,
        patch_id(),
        channels(&device_output(63), 2)
    ));
    // A pair the show may have but the device here has no second output for: alone.
    set(&mut s, channels(&device_output(1), 2));
    set(&mut s, effects(&device_output(1), &[trim(9, -6.0)]));
    s.run(200);
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
}

/// Values, bypass, order, undo and redo while cues play: heard at once, without a click or a gap.
#[test]
fn an_outputs_effects_are_edited_while_cues_play() {
    for at in [cue_output(0), device_output(0)] {
        let steady = wav(&dc(80_000, 0.25));
        let mut s = show(workspace(vec![audio(1, &steady, 0)]));
        start(&mut s, 1);
        s.run(1000);
        let heard = |s: &mut OfflineShow, want: f32, what: &str| {
            s.run(1200);
            let x = s.channel(0);
            assert_level(&x[x.len() - 200..], want, 2e-3, what);
        };
        heard(&mut s, 0.25, "dry");
        set(&mut s, effects(&at, &[trim(1, -6.02), echo(2, 100, 0.0)]));
        heard(&mut s, 0.25, "a half, twice");
        let built = s.control().mixer().effects_cost();
        let value =
            |v: f64| json!({ "type": "set_param", "id": uid(1), "param": "output", "value": v });
        set(&mut s, change(&at, value(0.0)));
        heard(&mut s, 0.5, "a value");
        let tick = json!({ "type": "set_on", "id": uid(2), "value": false });
        set(&mut s, change(&at, tick));
        heard(&mut s, 0.25, "bypassed");
        assert_eq!(s.control().mixer().effects_cost(), built, "the same chain");
        let order = json!({ "type": "move", "id": uid(2), "index": 0 });
        set(&mut s, change(&at, order));
        heard(&mut s, 0.25, "another order");
        for (redo, want) in [(false, 0.25), (false, 0.5), (false, 0.25), (true, 0.5)] {
            let id = s.request_id();
            let replies = s.send(match redo {
                false => ClientMessage::Undo { id },
                true => ClientMessage::Redo { id },
            });
            assert!(accepted(&replies));
            heard(&mut s, want, "undone or redone");
        }
        set(&mut s, effects(&at, &[]));
        heard(&mut s, 0.25, "dry again");
        assert_eq!(s.control().mixer().effects_cost(), 0);
        let x = s.channel(0);
        assert!(
            largest_step(&x[200..]) < 0.02,
            "{}",
            largest_step(&x[200..])
        );
        // A chain put in place of another has no echo yet: half the sound for its first 100 frames.
        assert!(x[200..].iter().all(|v| *v > 0.12), "a gap");
    }
}

/// An echo that goes on, on cue output 1.
fn endless() -> Value {
    echo(9, 400, 95.0)
}

/// A show with [`endless`] on cue output 1, cue 1 through it, stopped and ringing.
fn ringing() -> OfflineShow {
    let sound = wav(&dc(800, 0.25));
    let long = wav(&dc(40_000, 0.25));
    let mut ws = workspace(vec![audio(1, &sound, 0), audio(2, &long, 0)]);
    ws.settings.panic_duration = secs(2000);
    let mut s = show(ws);
    set(&mut s, effects(&cue_output(0), &[endless()]));
    start(&mut s, 1);
    s.run(2000);
    assert!(s.control().is_idle());
    assert!(rms(&s.channel(0)[1500..]) > 0.1);
    s
}

/// Panic fades what an output's effects sound, with nothing of a cue left, and nothing rings after
/// it; a second press cuts it. Hard Stop All and Reset All cut it, Stop All lets it ring.
#[test]
fn a_panic_leaves_nothing_ringing_in_an_output() {
    let mut s = ringing();
    let from = s.now() as usize;
    s.transport(TransportAction::Panic);
    s.run(4000);
    let x = s.channel(0);
    let (early, late) = (rms(&x[from..from + 400]), rms(&x[from + 1200..from + 1600]));
    assert!(late > 0.005 && late < 0.6 * early, "{early} {late}");
    assert!(x[from + 2000..].iter().all(|v| *v == 0.0));

    // A cue started within the fade is heard whole a moment later, and rings.
    let mut s = ringing();
    s.transport(TransportAction::Panic);
    s.run(400);
    let from = start(&mut s, 2) as usize;
    s.run(4000);
    let x = s.channel(0);
    assert_level(
        &x[from + 2 * DEZIP + 10..from + 390],
        0.25,
        0.01,
        "its start",
    );
    assert!(
        x[from + 1000] > 0.4,
        "through the effects: {}",
        x[from + 1000]
    );

    for (what, silent) in [
        (vec![TransportAction::Panic, TransportAction::Panic], true),
        (vec![TransportAction::HardStopAll], true),
        (vec![TransportAction::ResetAll], true),
        (vec![TransportAction::StopAll], false),
    ] {
        let mut s = ringing();
        let mut from = 0;
        for action in &what {
            from = s.now() as usize;
            s.transport(action.clone());
            s.run(300);
        }
        s.run(700);
        let x = s.channel(0);
        assert!(rms(&x[from - 300..from]) > 0.01, "{what:?}");
        let quiet = x[from + 1..].iter().all(|v| *v == 0.0);
        assert_eq!(quiet, silent, "{what:?}");
    }
}

/// A cue that comes while a panic fades another takes the output's effects over at once: what fades
/// leaves nothing ringing in them, whatever comes and whatever is pressed next.
#[test]
fn what_a_panic_fades_leaves_no_echo_under_the_next_go() {
    let play = |n, audition| TransportAction::Start {
        cue: id(n),
        audition,
    };
    let go = || vec![play(2, false)];
    for (after, actions) in [
        (100, go()),
        (400, go()),
        (1000, go()),
        (400, vec![play(2, true)]),
        (400, vec![play(2, false), play(3, false)]),
        (400, vec![play(2, false), TransportAction::Panic]),
        (400, vec![play(2, false), TransportAction::HardStopAll]),
        (
            400,
            vec![
                play(2, false),
                TransportAction::PauseAll,
                TransportAction::ResumeAll,
            ],
        ),
    ] {
        let what = format!("{actions:?} +{after}");
        let silent = wav(&dc(40_000, 0.0));
        let mut ws = workspace(vec![
            audio(1, &wav(&dc(40_000, 0.5)), 0),
            audio(2, &silent, 0),
            audio(3, &silent, 0),
        ]);
        ws.settings.panic_duration = secs(2000);
        let mut s = show(ws);
        set(&mut s, effects(&cue_output(0), &[endless()]));
        start(&mut s, 1);
        s.run(2000);
        s.transport(TransportAction::Panic);
        s.run(after);
        let from = s.now() as usize;
        for action in actions {
            s.transport(action);
            s.run(BLOCK);
        }
        s.run(10_000);
        let x = s.channel(0);
        assert!(x[from - 50] > 0.1, "{what}: it was fading");
        // The first starts within a block or two.
        let left = &x[from + 2 * BLOCK as usize + DEZIP..];
        let peak = left.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert_eq!(peak, 0.0, "{what}");
    }
}

/// Pause All and then Hard Stop All, Reset All or a double Panic, in the same wake or a block later while
/// the pause's declick still sounds: silent from the cut on. A cue started right after it is heard,
/// echo and all, as if nothing had played before.
#[test]
fn a_cut_right_after_a_pause_leaves_no_echo() {
    // Blocks shorter than the declick.
    const SHORT: u64 = 16;
    let sound = wav(&dc(800, 0.25));
    let long = wav(&dc(40_000, 0.25));
    for at in [cue_output(0), device_output(0)] {
        for cut in [
            vec![TransportAction::HardStopAll],
            vec![TransportAction::ResetAll],
            vec![TransportAction::Panic, TransportAction::Panic],
        ] {
            for apart in [0, SHORT] {
                let what = format!("{at} {cut:?} {apart}");
                let render = |before: bool, after: bool| {
                    let ws = workspace(vec![audio(1, &sound, 0), audio(2, &long, 0)]);
                    let mut s = show_at(ws, RATE, SHORT);
                    set(&mut s, effects(&at, &[endless()]));
                    s.run(160);
                    if before {
                        start(&mut s, 2);
                    }
                    s.run(1600);
                    if before {
                        s.transport(TransportAction::PauseAll);
                    }
                    s.run(apart);
                    let from = s.now() as usize;
                    if before {
                        cut.iter().for_each(|a| {
                            s.transport(a.clone());
                        });
                    }
                    if after {
                        start(&mut s, 1);
                    }
                    s.run(4000);
                    (s.channel(0).to_vec(), from)
                };
                let (x, from) = render(true, false);
                assert!(x[from - 100] > 0.4, "{what}: it played");
                let peak = x[from..].iter().fold(0.0f32, |m, v| m.max(v.abs()));
                assert_eq!(peak, 0.0, "{what}");
                let ((x, from), (alone, _)) = (render(true, true), render(false, true));
                assert_level(&x[from..from + 390], 0.25, 1e-3, "from its first sample");
                assert!(x[from + 1000] > 0.4, "{what}: its echo");
                assert!(x[from..] == alone[from..], "{what}");
            }
        }
    }
}

/// What a cut is tried after: what is done, and the blocks after it on which the cut comes.
type Before = (
    &'static str,
    fn(&mut DeviceShow),
    std::ops::Range<u64>,
    fn(&mut DeviceShow),
);

/// Cue 1's loop end moved and put back: a voice of its own takes the sound over 12.5 blocks later,
/// sent to the mixer up to a block ahead.
fn another_voice(s: &mut DeviceShow) {
    let id = s.next_id();
    let command = Command::SetCueProperty {
        id: crate::show::id(1),
        property: openlab_core::CueProperty::KindFields {
            value: (json!({ "slices": [{ "time": 1.5, "play_count": 0 }] }).as_object())
                .cloned()
                .unwrap(),
        },
    };
    let command = Box::new(command);
    let coalesce = None;
    assert!(accepted(&s.say(ClientMessage::Command {
        id,
        command,
        coalesce
    })));
    let id = s.next_id();
    assert!(accepted(&s.say(ClientMessage::Undo { id })));
}

fn pause_all(s: &mut DeviceShow) {
    s.transport(TransportAction::PauseAll);
}

fn resume_after_a_pause(s: &mut DeviceShow) {
    pause_all(s);
    s.play(5 * BLOCK);
    s.transport(TransportAction::ResumeAll);
}

fn go_on(s: &mut DeviceShow, n: u128) {
    s.transport(TransportAction::Start {
        cue: id(n),
        audition: false,
    });
}

const BEFORE: [Before; 6] = [
    ("a start", |s| go_on(s, 4), 0..3, |_| {}),
    ("another voice", another_voice, 10..15, |_| {}),
    (
        "another voice, paused with the cut",
        another_voice,
        10..15,
        pause_all,
    ),
    ("a resume", resume_after_a_pause, 0..3, |_| {}),
    (
        "a resume, paused with the cut",
        resume_after_a_pause,
        0..3,
        pause_all,
    ),
    ("a pause", |_| {}, 0..1, pause_all),
];

/// A cut lets nothing of what played before it into the effects of an output again, on whichever
/// block it comes around a voice's start or resume, or a pause: silent once the declick is over. What
/// starts right after it goes through them from its first sample.
#[test]
fn nothing_from_before_a_cut_rings_in_an_output() {
    cut_around_voices(false);
}

/// The same on a second device, at another rate than the primary.
#[test]
fn nothing_from_before_a_cut_rings_in_an_output_of_a_second_device() {
    cut_around_voices(true);
}

fn cut_around_voices(second: bool) {
    let long = wav(&dc(RATE as usize * 4, 0.25));
    let short = wav(&dc(800, 0.25));
    let make = |at: &Value| {
        let cues = vec![
            with_slices(audio(1, &long, 0), &[(2.0, 0)], 1),
            audio(2, &short, 0),
            audio(3, &long, 0),
            audio(4, &long, 0),
        ];
        let on = vec![
            listed(DEV, DEV_NAME, 2),
            listed_at(DEV2, DEV2_NAME, 2, RATE2),
        ];
        let name = if second { DEV2_NAME } else { DEV_NAME };
        let mut s = two_patch_show_of(workspace(cues), DEV2_NAME, on, |c| {
            let mapping = PatchMapping {
                device: name.into(),
                channels: vec![0, 1],
                system: false,
            };
            let id = openlab_core::WorkspaceId(Uuid::from_u128(1));
            (c.machine.set_patch_mapping(id, patch_id(), mapping)).unwrap();
        });
        s.wait_output(DEV2_NAME);
        set(&mut s, effects(at, &[endless()]));
        s.run(BLOCK * 4);
        s
    };
    let hard = [TransportAction::HardStopAll];
    let reset = [TransportAction::ResetAll];
    let panics = [TransportAction::Panic, TransportAction::Panic];
    // None: the show is closed.
    let cuts: [Option<&[TransportAction]>; 4] = [Some(&hard), Some(&reset), Some(&panics), None];
    let mut wrong = Vec::new();
    for at in [cue_output(0), device_output(0)] {
        let heard = |s: &DeviceShow| s.device_channel(if second { DEV2 } else { DEV }, 0);
        // Two blocks at the device's rate: what was sent ahead, and its declick.
        let over = 2 * 96;
        for (name, before, blocks, with) in BEFORE {
            for blocks in blocks {
                for (k, cut) in cuts.iter().enumerate() {
                    let render = |played: bool, after: bool| {
                        let mut s = make(&at);
                        if played {
                            // Cues paused as one are held on one sample, also with a voice whose
                            // start is still ahead: the other plays on until then.
                            go_on(&mut s, 1);
                            go_on(&mut s, 3);
                        }
                        s.play(1600);
                        if played {
                            before(&mut s);
                        }
                        // The same time in both, though the resume took some.
                        s.play(blocks * BLOCK);
                        if !played && name.starts_with("a resume") {
                            s.play(5 * BLOCK);
                        }
                        if played {
                            with(&mut s);
                            match cut {
                                Some(actions) => (actions.iter()).for_each(|a| {
                                    s.transport(a.clone());
                                }),
                                None => {
                                    let id = s.next_id();
                                    s.say(ClientMessage::Close {
                                        id,
                                        doc: None,
                                        discard_changes: true,
                                    });
                                }
                            }
                        }
                        let from = heard(&s).len();
                        if after {
                            go_on(&mut s, 2);
                        }
                        s.play(2400);
                        (heard(&s), from)
                    };
                    let what = format!("{at} second {second}, {name}, {blocks} blocks, cut {k}");
                    let (x, from) = render(true, false);
                    assert!(x[from - 200] > 0.2, "{what}: it played");
                    let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                    let left = peak(&x[from + over..]);
                    if left != 0.0 {
                        wrong.push(format!("{what}: {left}"));
                    }
                    if cut.is_none() {
                        continue;
                    }
                    let ((x, from), (alone, alike)) = (render(true, true), render(false, true));
                    assert_eq!(from, alike);
                    let beside: Vec<f32> = (x[from + over..].iter())
                        .zip(&alone[from + over..])
                        .map(|(a, b)| a - b)
                        .collect();
                    assert!(alone[from + over] > 0.2, "{what}: the next cue plays");
                    assert!(peak(&alone[from + 1200..]) > 0.4, "{what}: its echo");
                    if peak(&beside) > 1e-5 {
                        wrong.push(format!("{what}, a GO after it: {}", peak(&beside)));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), wrong.join("\n"));
}

/// A patch with effects on many outputs removed and brought back over and over, silent all the while:
/// they are there every time, and heard.
#[test]
fn removing_a_patch_and_undoing_it_any_number_of_times_keeps_its_effects() {
    let ws = workspace(vec![audio(1, &wav(&dc(800, 0.25)), 0)]);
    // As many slots as on a device: a slot is used again only after all the others.
    let mut c = config(&ws);
    c.mixer_patches = openlab_audio::MAX_PATCHES;
    let mixer = openlab_audio::MixerConfig {
        patches: c.mixer_patches,
        ..mixer_config()
    };
    let mut s = OfflineShow::new(ws, mixer, c).unwrap();
    s.settle_media();
    set(&mut s, json!({ "type": "channel_count", "value": 8 }));
    set(&mut s, effects(&cue_output(0), &[endless()]));
    for n in 1..8 {
        set(&mut s, effects(&cue_output(n), &[trim(1, -6.0)]));
    }
    s.run(BLOCK * 4);
    let cost = s.control().mixer().effects_cost();
    for round in 1..=40 {
        let id = s.request_id();
        assert!(accepted(&s.send(ClientMessage::Command {
            id,
            command: Box::new(Command::RemovePatch {
                id: patch_id(),
                even_if_used: true,
            }),
            coalesce: None,
        })));
        s.run(BLOCK * 4);
        assert_eq!(s.control().mixer().effects_cost(), 0, "{round}");
        let id = s.request_id();
        assert!(accepted(&s.send(ClientMessage::Undo { id })));
        s.run(BLOCK * 4);
        let warnings = s.control().snapshot().warnings;
        assert_eq!(in_force(&warnings), [], "{round}");
        assert_eq!(s.control().mixer().effects_cost(), cost, "{round}");
    }
    let from = start(&mut s, 1) as usize;
    s.run(2000);
    let x = s.channel(0)[from + 1000];
    assert!(x > 0.4, "its echo: {x}");
}

fn phones() -> PatchId {
    PatchId(Uuid::from_u128(77))
}

/// An audition on a patch of its own touches nothing of the show's effects; on the show's patch
/// it goes through them as any cue does.
#[test]
fn auditions_go_through_the_effects_of_the_patch_they_play_on() {
    let render = |audition: Option<bool>| {
        let sound = wav(&noise());
        let mut ws = workspace(vec![audio(1, &sound, 0), audio(2, &sound, 0)]);
        let mut patch = ws.patches[0].clone();
        patch.id = phones();
        ws.patches.push(patch);
        let reverb = effect(9, "reverb", json!({ "mix": 50.0 }));
        let chain = serde_json::from_value(json!({ "effects": [reverb], "channels": 2 })).unwrap();
        ws.patches[0].outputs[0].chain = chain;
        if audition == Some(true) {
            let on = openlab_core::AuditionOutput::Patch(phones());
            ws.settings.audition.audio = on;
        }
        let mut c = config(&ws);
        c.devices = vec![DeviceInfo {
            name: "Offline".into(),
            output_channels: 4,
        }];
        for (patch, on) in [(patch_id(), vec![0, 1]), (phones(), vec![2, 3])] {
            let on = PatchMapping {
                device: "Offline".into(),
                channels: on,
                system: false,
            };
            c.machine.set_patch_mapping(ws.id, patch, on).unwrap();
        }
        let mut m = mixer_config();
        m.output_channels = 4;
        let mut s = OfflineShow::new(ws, m, c).unwrap();
        s.settle_media();
        s.run(BLOCK * 4);
        start(&mut s, 1);
        s.run(1000);
        if audition.is_some() {
            s.transport(TransportAction::Start {
                cue: id(2),
                audition: true,
            });
        }
        s.run(5000);
        let all: Vec<Vec<f32>> = (0..4).map(|k| s.channel(k)).collect();
        all
    };
    let alone = render(None);
    let apart = render(Some(true));
    assert!(alone[..2] == apart[..2], "the house is what it was");
    assert!(rms(&apart[2]) > 0.01);
    assert!(
        apart[3].iter().all(|x| *x == 0.0),
        "dry: {}",
        rms(&apart[3])
    );
    let same = render(Some(false));
    // Only through the pair's effects is it heard on the second output.
    assert!(rms(&same[1][3000..]) > 1.2 * rms(&alone[1][3000..]));
}

/// A patch resized, or removed, while its outputs ring: the sound goes on to its end, and the slot
/// is free after it.
#[test]
fn a_patch_changed_while_its_outputs_ring_rings_out() {
    let mut s = ringing();
    let from = s.channel(0).len();
    set(&mut s, json!({ "type": "channel_count", "value": 4 }));
    s.run(2000);
    let x = s.channel(0);
    assert!(rms(&x[from + 1000..]) > 0.05);
    assert!(largest_step(&x[from - 10..from + 200]) < 0.3);
    // The patch in its new size has the effects too.
    let from = start(&mut s, 2) as usize;
    s.transport(TransportAction::HardStopAll);
    let from = from.max(start(&mut s, 2) as usize);
    s.run(1200);
    let x = s.channel(0);
    assert_level(&x[from + 20..from + 380], 0.25, 0.01, "the cue");
    assert!(x[from + 700] > 0.45, "its echo: {}", x[from + 700]);

    let mut s = ringing();
    let command = Command::RemovePatch {
        id: patch_id(),
        even_if_used: true,
    };
    let from = s.channel(0).len();
    let request = s.request_id();
    assert!(accepted(&s.send(ClientMessage::Command {
        id: request,
        command: Box::new(command),
        coalesce: None,
    })));
    s.run(2000);
    assert!(rms(&s.channel(0)[from + 1000..]) > 0.05, "it rings on");
    let id = s.request_id();
    assert!(accepted(&s.send(ClientMessage::Undo { id })));
    s.run(200);
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
}

/// The settings are in the show file, and a show opened with them has them from the first cue.
#[test]
fn an_outputs_effects_are_saved_with_the_show() {
    let mut s = show(workspace(vec![audio(1, &wav(&dc(8000, 0.5)), 0)]));
    set(&mut s, effects(&cue_output(0), &[trim(1, -6.02)]));
    set(&mut s, channels(&cue_output(0), 2));
    set(&mut s, effects(&device_output(0), &[trim(2, -6.02)]));
    let saved = save_show(s.control().workspace()).unwrap();
    let loaded = load_show(&saved).unwrap();
    assert_eq!(loaded.warnings, []);
    assert_eq!(&loaded.workspace, s.control().workspace());
    let mut s = show(loaded.workspace);
    let from = start(&mut s, 1) as usize;
    s.run(2000);
    assert_level(&s.channel(0)[from + 10..], 0.125, 1e-3, "a quarter");
}

/// Reverbs that only cost, `count` of them on each of the patch's outputs.
fn heavy(ws: &mut Workspace, outputs: usize) {
    let list: Vec<Value> = (1..=4)
        .map(|k| effect(k, "reverb", json!({ "mix": 0.0 })))
        .collect();
    let patch = &mut ws.patches[0];
    let first = patch.outputs[0].clone();
    patch.outputs = vec![first; outputs];
    for o in &mut patch.outputs {
        o.chain = serde_json::from_value(json!({ "effects": list })).unwrap();
    }
}

fn notice_codes(msgs: &[ServerMessage]) -> Vec<(String, PatchId)> {
    in_force(&warnings(msgs))
}

/// Effects there is no room for are not put in: the output plays dry, the warning says which patch,
/// and goes when they fit.
#[test]
fn effects_over_the_budget_are_refused_with_a_warning_that_goes_with_them() {
    let mut ws = workspace(vec![audio(1, &wav(&dc(40_000, 0.5)), 0)]);
    // At 48 kHz 48 reverbs fill the budget: twelve outputs of four.
    heavy(&mut ws, 14);
    let c = config_at(&ws, 48_000, 512);
    let mut s = OfflineShow::new(ws, mixer_config_at(48_000, 512), c).unwrap();
    s.settle_media();
    s.run(2048);
    let over = ("effects_over_budget".to_owned(), patch_id());
    let list = in_force(&s.control().snapshot().warnings);
    assert_eq!(list, [over.clone(), over.clone()]);
    assert_eq!(notice_codes(&s.take_outbound()).len() % 2, 0);
    let mixer = s.control().mixer();
    assert!(mixer.effects_cost() <= mixer.effects_budget());
    // One output gives its share up.
    set(&mut s, effects(&cue_output(0), &[]));
    s.run(4096);
    set(&mut s, json!({ "type": "master_db", "value": -1.0 }));
    s.run(2048);
    assert_eq!(in_force(&s.control().snapshot().warnings), [over]);
    // The show that has none left has no warning.
    for o in 1..14 {
        set(&mut s, effects(&cue_output(o), &[]));
    }
    s.run(2048);
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
    assert_eq!(s.control().mixer().effects_cost(), 0);
}

/// The lost device back: nothing of what rang is heard, and the next cue has the effects.
#[test]
fn a_device_lost_while_an_output_rings_comes_back_silent() {
    let sound = wav(&dc(800, 0.25));
    let mut ws = workspace(vec![audio(1, &sound, 0)]);
    let chain = json!({ "effects": [endless()] });
    ws.patches[0].outputs[0].chain = serde_json::from_value(chain).unwrap();
    let mut s = device_show(ws);
    s.run(BLOCK * 4);
    let go = |s: &mut DeviceShow| {
        s.transport(TransportAction::Start {
            cue: id(1),
            audition: false,
        });
    };
    go(&mut s);
    s.run(2000);
    assert!(rms(&s.channel(0)[1500..]) > 0.05);
    unplug(&mut s, DEV);
    s.wait_wall(Duration::from_secs(3), 3);
    let from = s.channel(0).len();
    s.fake.plug(listed(DEV, DEV_NAME, 2));
    s.wait_wall(Duration::from_secs(1), 2);
    assert!(!s.control().device_down());
    s.run(4000);
    let x = s.channel(0);
    assert!(x.len() > from + 3000);
    assert!(x[from..].iter().all(|v| *v == 0.0), "a stale tail");
    go(&mut s);
    s.run(2000);
    assert!(rms(&s.channel(0)[x.len() + 1400..]) > 0.05, "its echo");
}

/// A patch mapped to another device takes its effects there, at that device's rate; what rang on the
/// first rings out there, and a panic reaches both.
#[test]
fn an_outputs_effects_go_with_the_patch_to_another_device() {
    let mut ws = workspace(vec![audio(1, &wav(&dc(60_000, 0.25)), 0)]);
    let chain = json!({ "effects": [echo(9, 1600, 50.0)] });
    ws.patches[0].outputs[0].chain = serde_json::from_value(chain.clone()).unwrap();
    ws.settings.panic_duration = secs(800);
    let mut s = two_device_show_of(ws, |_| {});
    s.transport(TransportAction::Start {
        cue: id(1),
        audition: false,
    });
    s.run(6000);
    map_patch(&mut s, patch_id(), DEV2_NAME);
    s.run(2500);
    let last = |s: &DeviceShow, dev: &str| *s.device_channel(dev, 0).last().unwrap();
    assert!(last(&s, DEV2) > 0.4, "through them: {}", last(&s, DEV2));
    assert!(last(&s, DEV) > 0.05, "rings out: {}", last(&s, DEV));
    s.transport(TransportAction::Panic);
    s.run(1200);
    let silent = |s: &DeviceShow, dev: &str| {
        let x = s.device_channel(dev, 0);
        x[x.len() - 200..].iter().all(|v| *v == 0.0)
    };
    assert!(silent(&s, DEV) && silent(&s, DEV2));
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
}

/// One rule at a reopen with shorter blocks: on the wake that sees the device open, the cues
/// started last lose their effects, then the outputs, until the rest fit; with longer ones the
/// outputs have theirs again.
#[test]
fn a_device_opened_again_with_shorter_blocks_is_fitted_at_once() {
    let reverbs = |n: u128| {
        let list: Vec<Value> = (1..=8)
            .map(|k| effect(k, "reverb", json!({ "mix": 0.0 })))
            .collect();
        with_effects(audio(n, &wav(&dc(120_000, 0.02)), 0), &list)
    };
    // At 8 kHz a whole budget is 288 reverbs, a third of it 96: 26 outputs of four and ten cues of
    // eight are 184.
    let mut ws = workspace((1..=10).map(reverbs).collect());
    heavy(&mut ws, 26);
    let mut s = device_show(ws);
    s.run(BLOCK * 8);
    for n in 1..=10 {
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
    }
    s.run(2000);
    assert!(warnings(&s.take_outbound()).is_empty());
    let full = s.control().mixer().effects_cost();
    s.fake.set_block(16);
    assert_eq!(set_buffer(&mut s, DEV_NAME, 16), Ok(()));
    s.settle_devices();
    // Not one block later: the chains are on their way out before the new blocks are counted.
    let msgs = s.take_outbound();
    let dry = (1..=10).filter(|&n| notices(&msgs, id(n)) == ["effects_over_budget"]);
    assert_eq!(dry.count(), 10, "all the cues first");
    let outputs = notice_codes(&msgs).len();
    assert!(outputs > 0, "then outputs");
    s.run(400);
    let mixer = s.control().mixer();
    assert!(mixer.effects_cost() <= mixer.effects_budget());
    assert!(
        mixer.effects_cost() > mixer.effects_budget() * 9 / 10,
        "no more"
    );
    let left = in_force(&s.control().snapshot().warnings).len();
    assert_eq!(left, 2);
    s.fake.set_block(64);
    assert_eq!(set_buffer(&mut s, DEV_NAME, 64), Ok(()));
    s.settle_devices();
    s.run(2000);
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
    let now = s.control().mixer().effects_cost();
    assert!(
        now > full / 2 && now < full,
        "the outputs': {now} of {full}"
    );
}

/// A device lost and back with much shorter blocks: its cues ended with it, and the effects of its
/// outputs are weighed for the new blocks as it opens; those past them are out, and told of.
#[test]
fn a_device_back_from_a_loss_with_shorter_blocks_is_fitted_at_once() {
    // At 8 kHz blocks of 16 have room for 96 reverbs: 30 outputs of four are 120.
    let mut ws = workspace(vec![audio(1, &wav(&dc(120_000, 0.02)), 0)]);
    heavy(&mut ws, 30);
    let mut s = device_show(ws);
    s.run(BLOCK * 8);
    let before = s.control().mixer().effects_cost();
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
    unplug(&mut s, DEV);
    s.fake.set_block(16);
    s.fake.plug(listed(DEV, DEV_NAME, 2));
    s.wait_wall(std::time::Duration::from_secs(1), 2);
    assert!(!s.control().device_down());
    // Before it has played long enough to be found out by its callbacks.
    let over = ("effects_over_budget".to_owned(), patch_id());
    assert!(in_force(&s.control().snapshot().warnings).contains(&over));
    s.run(400);
    let mixer = s.control().mixer();
    let (cost, budget) = (mixer.effects_cost(), mixer.effects_budget());
    assert!(before > budget, "{before} of {budget}");
    assert!(
        cost <= budget && cost > budget * 9 / 10,
        "{cost} of {budget}"
    );
}

/// Auditions beside the show as a device opens again with shorter blocks: theirs are the effects
/// that go, the show's all stay, and every cue plays on.
#[test]
fn auditions_lose_their_effects_before_the_show_as_blocks_get_shorter() {
    let reverbs: Vec<Value> = (1..=8)
        .map(|k| effect(k, "reverb", json!({ "mix": 0.0 })))
        .collect();
    let sound = wav(&dc(120_000, 0.02));
    let cues = (1..=14).map(|n| with_effects(audio(n, &sound, 0), &reverbs));
    let mut s = device_show(workspace(cues.collect()));
    // The show's ten take 80 of the 96 reverbs that blocks of 16 have room for, the auditions 32.
    // The auditions began first: age gives them no right to stay.
    for n in (11..=14).chain(1..=10) {
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: n > 10,
        });
    }
    s.run(2000);
    assert!(warnings(&s.take_outbound()).is_empty());
    s.fake.set_block(16);
    assert_eq!(set_buffer(&mut s, DEV_NAME, 16), Ok(()));
    s.settle_devices();
    let msgs = s.take_outbound();
    let dry: Vec<u128> = (1..=14)
        .filter(|&n| notices(&msgs, id(n)) == ["effects_over_budget"])
        .collect();
    assert_eq!(dry, [13, 14]);
    s.run(400);
    let mixer = s.control().mixer();
    let all = mixer.effects_cost() + mixer.guest_effects_cost();
    assert!(all <= mixer.effects_budget());
    let engine = s.control().engine();
    assert!((1..=10).all(|n| engine.state(id(n)) == openlab_core::CueState::Running));
    assert_eq!(engine.auditioning().count(), 4);
}

/// A cue through `count` reverbs that ring for seconds.
fn hall(n: u128, count: u128) -> openlab_core::Cue {
    let reverbs: Vec<Value> = (1..=count)
        .map(|k| effect(k, "reverb", json!({ "mix": 100.0, "decay": 8.0 })))
        .collect();
    with_effects(audio(n, &wav(&dc(120_000, 0.02)), 0), &reverbs)
}

fn play(s: &mut DeviceShow, cues: impl IntoIterator<Item = u128>) {
    for n in cues {
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
    }
    s.run(2000);
}

/// Stops them; their effects ring on.
fn let_ring(s: &mut DeviceShow, cues: std::ops::RangeInclusive<u128>) {
    for n in cues.clone() {
        s.transport(TransportAction::Stop {
            cue: id(n),
            fade_out: None,
        });
    }
    s.run(2000);
    assert_eq!(tailing(s, cues.clone()), cues.count());
}

fn tailing(s: &DeviceShow, mut cues: std::ops::RangeInclusive<u128>) -> usize {
    let engine = s.control().engine();
    cues.by_ref().filter(|&n| engine.is_tailing(id(n))).count()
}

/// Echoes that fit beside the cues which keep their effects in shorter blocks ring on: they are
/// weighed once the effects of the others are out, not before.
#[test]
fn a_tail_that_fits_once_a_cue_has_given_its_effects_up_rings_on() {
    // At 8 kHz a reverb costs 1,040 of the 100,000 blocks of 16 have: 14 cues of seven are too
    // many, 13 and the two that ring are 96,720.
    let mut s = device_show(workspace(
        (1..=14).map(|n| hall(n, 7)).chain([hall(15, 2)]).collect(),
    ));
    play(&mut s, 1..=15);
    let_ring(&mut s, 15..=15);
    s.take_outbound();
    s.fake.set_block(16);
    assert_eq!(set_buffer(&mut s, DEV_NAME, 16), Ok(()));
    s.settle_devices();
    s.run(800);
    let msgs = s.take_outbound();
    let dry = (1..=14).filter(|&n| notices(&msgs, id(n)) == ["effects_over_budget"]);
    assert_eq!(dry.count(), 1);
    assert_eq!(tailing(&s, 15..=15), 1, "its echoes were cut");
    assert_eq!(s.control().mixer().effects_cost(), 96_720);
}

/// Two short callbacks of a device with long blocks end no echoes; when they stay short, the
/// oldest go until the rest fit.
#[test]
fn a_few_short_callbacks_leave_what_rings_alone() {
    let mut s = device_show(workspace((1..=14).map(|n| hall(n, 8)).collect()));
    play(&mut s, 1..=14);
    let_ring(&mut s, 1..=14);
    let long = s.fake.block();
    s.fake.set_block(16);
    s.step();
    s.step();
    s.fake.set_block(long);
    s.run(800);
    assert_eq!(tailing(&s, 1..=14), 14);
    s.fake.set_block(16);
    s.run(800);
    // Eight reverbs cost 8,320 of 100,000.
    assert_eq!(tailing(&s, 1..=14), 12);
}

/// A Fade cue of 800 frames to `levels` of the patch.
fn patch_fade(levels: Value) -> openlab_core::CueKind {
    let curve = openlab_core::FadeCueCurve::like(openlab_core::FadeCurve::Linear);
    let fade = json!({
        "type": "fade", "target": null, "target_type": "patch", "target_patch": patch_id(),
        "duration": secs(800), "curve": curve, "stop_target_when_done": false, "mode": "absolute",
        "levels": { "master_db": null, "output_db": [], "crosspoints": [] },
        "patch_levels": levels,
    });
    serde_json::from_value(fade).unwrap()
}

/// A Fade cue that moves a device output's level moves it after its effects.
#[test]
fn a_fade_of_a_device_outputs_level_reaches_what_rings_in_it() {
    let kind = patch_fade(json!({ "device_output_db": [-120.0] }));
    let sound = wav(&dc(800, 0.25));
    let mut s = show(workspace(vec![audio(1, &sound, 0), cue(2, kind)]));
    set(&mut s, effects(&device_output(0), &[endless()]));
    start(&mut s, 1);
    s.run(2000);
    let from = start(&mut s, 2) as usize;
    s.run(2000);
    let x = s.channel(0);
    assert!(rms(&x[from - 400..from]) > 0.1);
    assert!(rms(&x[from + 300..from + 500]) > 0.02);
    assert!(x[from + 820..].iter().all(|v| *v == 0.0), "the tail too");
}

/// Effects that fault are out, the cue plays on dry, and the patch's warning says so until they are
/// edited; those of the other output play on.
#[test]
fn effects_of_an_output_that_fault_are_reported_and_leave_the_others() {
    let steady = wav(&dc(80_000, 0.25));
    let mut s = show(workspace(vec![audio(1, &steady, 0), audio(2, &steady, 1)]));
    for n in 0..2 {
        set(&mut s, effects(&cue_output(n), &[trim(1, -6.02)]));
    }
    start(&mut s, 1);
    start(&mut s, 2);
    s.run(1000);
    s.take_outbound();
    let from = s.channel(0).len();
    s.control_mut().break_output_effects(patch_id());
    s.run(1000);
    let x = s.channel(0);
    assert_level(&x[from + 200..], 0.25, 1e-3, "dry");
    assert_level(&s.channel(1)[from..], 0.125, 1e-3, "the other");
    assert!(largest_step(&x[from - 10..]) < 0.01);
    let fault = [("effect_fault".to_owned(), patch_id())];
    assert_eq!(in_force(&s.control().snapshot().warnings), fault);
    assert!(notice_codes(&s.take_outbound()).contains(&fault[0]));
    set(&mut s, effects(&cue_output(0), &[trim(1, -12.04)]));
    s.run(1000);
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
    assert_level(&s.channel(0)[from + 1500..], 0.0625, 1e-3, "tried again");
}

/// Outputs paired, or given other effects, while those are still being built: what played plays on
/// until they are there.
#[test]
fn an_outputs_effects_play_on_until_what_replaces_them_is_built() {
    let mut s = show(workspace(vec![audio(1, &wav(&dc(80_000, 0.25)), 0)]));
    set(&mut s, effects(&cue_output(0), &[trim(1, -6.02)]));
    start(&mut s, 1);
    s.run(1000);
    for property in [
        channels(&cue_output(0), 2),
        effects(&cue_output(0), &[trim(2, -6.02), trim(1, 0.0)]),
        channels(&cue_output(0), 1),
    ] {
        s.control_mut().hold_chains(true);
        set(&mut s, property.clone());
        let from = s.channel(0).len();
        s.run(500);
        s.control_mut().hold_chains(false);
        s.run(500);
        assert_level(&s.channel(0)[from..], 0.125, 0.04, &property.to_string());
        let x = s.channel(0);
        assert_level(&x[from..from + 500], 0.125, 1e-3, "until then");
        assert_level(&x[from + 700..], 0.125, 1e-3, "and after");
    }
    assert_eq!(in_force(&s.control().snapshot().warnings), []);
}

/// A patch on a device this computer lacks takes nothing of the effects of the one that plays; an
/// output set to go nowhere gives its share back.
#[test]
fn a_patch_that_plays_nowhere_holds_no_effects() {
    let mut ws = workspace(vec![]);
    let chain = json!({ "effects": [endless()] });
    ws.patches[0].outputs[0].chain = serde_json::from_value(chain).unwrap();
    let mapped = |device: &str| PatchMapping {
        device: device.into(),
        channels: vec![0, 1],
        system: false,
    };
    let cost = |device: &str| {
        let mut c = config(&ws);
        let on = mapped(device);
        c.machine.set_patch_mapping(ws.id, patch_id(), on).unwrap();
        let mut s = show_with(ws.clone(), c);
        s.run(BLOCK * 4);
        assert_eq!(in_force(&s.control().snapshot().warnings), []);
        s.control().mixer().effects_cost()
    };
    assert!(cost("Offline") > 0);
    assert_eq!(cost("Not here"), 0);
}

/// Regression: a patch's levels and a panic of its outputs take as long on a device at another rate as
/// on the main one (their length went out in the main one's frames).
#[test]
fn a_patch_on_a_device_at_another_rate_fades_in_the_same_time() {
    let fade = patch_fade(json!({ "master_db": -120.0 }));
    let ws = |rings: bool| {
        let sound = wav(&dc(if rings { 800 } else { 40_000 }, 0.25));
        let mut ws = workspace(vec![audio(1, &sound, 0), cue(2, fade.clone())]);
        ws.settings.panic_duration = secs(800);
        if rings {
            let chain = json!({ "effects": [endless()] });
            ws.patches[0].outputs[0].chain = serde_json::from_value(chain).unwrap();
        }
        ws
    };
    for rings in [false, true] {
        let on = vec![
            listed(DEV, DEV_NAME, 2),
            listed_at(DEV2, DEV2_NAME, 2, RATE2),
        ];
        let mut s = two_patch_show_of(ws(rings), DEV2_NAME, on, |c| {
            let mapping = PatchMapping {
                device: DEV2_NAME.into(),
                channels: vec![0, 1],
                system: false,
            };
            let id = openlab_core::WorkspaceId(Uuid::from_u128(1));
            (c.machine.set_patch_mapping(id, patch_id(), mapping)).unwrap();
        });
        s.wait_output(DEV2_NAME);
        s.run(BLOCK * 4);
        let start = |cue| TransportAction::Start {
            cue: id(cue),
            audition: false,
        };
        s.transport(start(1));
        s.run(2000);
        let from = s.device_channel(DEV2, 0).len();
        s.transport(if rings {
            TransportAction::Panic
        } else {
            start(2)
        });
        s.run(1600);
        let x = s.device_channel(DEV2, 0);
        let took = last_nonzero(&x).unwrap() - from;
        let want = 800 * RATE2 as usize / RATE as usize;
        // It begins within two blocks; an echo's own gap may come at the end.
        assert!(
            took <= want + 2 * 96 && took + 200 >= want,
            "{rings}: {took} frames, not {want}"
        );
    }
}
