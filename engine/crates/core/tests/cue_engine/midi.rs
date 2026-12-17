// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! MIDI cues (CT-31) and their problems: what GO, Send, pause and panic send, and a patch whose
//! device is gone. Virtual sample clock at 1 kHz: one second is 1000 samples.

use crate::common::*;
use openlab_core::*;
use uuid::Uuid;

fn midi_id(n: u128) -> MidiPatchId {
    MidiPatchId(Uuid::from_u128(n))
}

fn midi(n: u128, patch: Option<u128>, message: MidiCue) -> Cue {
    cue(
        n,
        CueKind::Midi {
            patch: patch.map(midi_id),
            message: Box::new(message),
        },
    )
}

/// A workspace with one MIDI patch, "Desk", on the device "Port 1".
fn ws_with(cues: Vec<Cue>) -> Workspace {
    let mut ws = workspace(cues);
    ws.midi_patches.push(MidiPatch {
        id: midi_id(1),
        name: "Desk".into(),
        device: Some("Port 1".into()),
    });
    ws
}

fn midi_rig(cues: Vec<Cue>, lookahead: SampleTime) -> Rig {
    let mut rig = Rig::on(
        ws_with(cues),
        EngineConfig::new(RATE, lookahead, 1).unwrap(),
    );
    rig.check_cache = true;
    rig
}

fn sent(actions: &[Action]) -> Vec<(SampleTime, Vec<u8>)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::SendMidi { at, bytes, .. } => Some((*at, bytes.clone())),
            _ => None,
        })
        .collect()
}

fn sent_until(rig: &mut Rig, from: SampleTime, to: SampleTime) -> Vec<(SampleTime, Vec<u8>)> {
    let mut out = Vec::new();
    let mut now = from;
    while now <= to {
        out.extend(sent(&rig.tick(now)));
        now += 10;
    }
    out
}

fn fader() -> MidiCue {
    MidiCue {
        command: MidiCommand::ControlChange,
        channel: 1,
        byte1: 7,
        byte2: 0,
        fade: true,
        duration: 2.0,
        fade_to: 100,
        ..MidiCue::default()
    }
}

/// F15: GO sends the message once, on the cue's patch, and the cue completes.
#[test]
fn go_sends_the_voice_message_once() {
    let mut rig = midi_rig(vec![midi(1, Some(1), MidiCue::default()), memo(2)], 0);
    let actions = rig.go(5);
    assert!(actions.contains(&Action::SendMidi {
        cue: id(1),
        at: 5,
        patch: midi_id(1),
        bytes: vec![0x90, 60, 64],
    }));
    assert_eq!(sent(&actions).len(), 1);
    assert_eq!(rig.state(1), CueState::Idle);
}

/// F15: Send sends once and moves neither the playhead nor the cue's state.
#[test]
fn send_message_sends_once_without_moving_the_playhead() {
    let mut rig = midi_rig(vec![midi(1, Some(1), MidiCue::default()), memo(2)], 0);
    let actions = rig.preview(40, 1);
    assert_eq!(sent(&actions), vec![(40, vec![0x90, 60, 64])]);
    assert_eq!(rig.state(1), CueState::Idle);
    assert_eq!(sent(&rig.go(50)).len(), 1, "the playhead was still on it");
}

/// F15: a cue with no patch is broken and sends nothing; a SysEx that does not parse too (F18).
#[test]
fn an_unset_patch_or_a_bad_sysex_breaks_the_cue() {
    let mut rig = midi_rig(vec![midi(1, None, MidiCue::default())], 0);
    assert_eq!(rig.problems(1), vec![CueProblem::MidiPatchUnset]);
    assert!(sent(&rig.go(0)).is_empty());
    let mut rig = Rig::checked(vec![midi(1, Some(9), MidiCue::default())]);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::MidiPatchMissing { patch: midi_id(9) }]
    );
    assert!(sent(&rig.go(0)).is_empty());
    let sysex = MidiCue {
        message_type: MidiMessageType::Sysex,
        sysex: "43 1".into(),
        ..MidiCue::default()
    };
    let mut rig = midi_rig(vec![midi(1, Some(1), sysex)], 0);
    assert_eq!(
        rig.problems(1),
        vec![CueProblem::MidiSysexInvalid {
            problem: SysExProblem::OddDigits
        }]
    );
    assert_eq!(rig.state(1), CueState::Broken);
    assert!(sent(&rig.go(0)).is_empty());
}

/// F4: a patch's device leaves: its cues show broken naming the device and GO sends nothing;
/// the device comes back and the next GO sends.
#[test]
fn a_device_unplugged_mid_show_breaks_its_cues_until_it_returns() {
    let mut rig = midi_rig(
        vec![
            midi(1, Some(1), MidiCue::default()),
            midi(2, Some(1), MidiCue::default()),
            memo(3),
        ],
        0,
    );
    rig.at(
        1,
        Input::MidiOutputs {
            devices: vec!["Port 1".into()],
        },
    );
    assert!(rig.problems(1).is_empty());
    assert_eq!(sent(&rig.go(10)).len(), 1);
    rig.at(20, Input::MidiOutputs { devices: vec![] });
    assert_eq!(
        rig.problems(2),
        vec![CueProblem::MidiDeviceMissing {
            patch: midi_id(1),
            device: Some("Port 1".into()),
        }]
    );
    let actions = rig.go(30);
    assert!(sent(&actions).is_empty());
    assert!(actions.contains(&Action::Warning(EngineWarning::CueBroken { cue: id(2) })));
    // The device returns: the mark clears and the next GO on the cue sends.
    rig.at(
        40,
        Input::MidiOutputs {
            devices: vec!["Port 1".into()],
        },
    );
    assert!(rig.problems(2).is_empty());
    rig.at(
        41,
        Input::SetPlayhead {
            list: list(),
            cue: Some(id(2)),
        },
    );
    assert_eq!(sent(&rig.go(50)), vec![(50, vec![0x90, 60, 64])]);
}

/// F16: a controller fade sends rising values over its duration, about 30 a second, ending on
/// the end value; pause holds it and resume carries on; stop and panic end it.
#[test]
fn a_controller_fade_rises_over_its_duration_and_pause_holds_it() {
    let mut rig = midi_rig(vec![midi(1, Some(1), fader())], 10);
    let mut before = sent(&rig.go(0));
    before.extend(sent_until(&mut rig, 0, 1_000));
    rig.pause(1_005, 1);
    assert!(sent_until(&mut rig, 1_010, 5_000).is_empty());
    rig.resume(5_000, 1);
    let after = sent_until(&mut rig, 5_000, 8_000);
    let values: Vec<u8> = before.iter().chain(&after).map(|(_, b)| b[2]).collect();
    assert_eq!(values.first(), Some(&0));
    assert_eq!(values.last(), Some(&100));
    assert!(values.windows(2).all(|w| w[0] < w[1]), "{values:?}");
    assert!((55..=62).contains(&values.len()), "{}", values.len());
    // The last one goes at the fade's end: two seconds of playing, four of pause.
    let (last_at, _) = after.last().unwrap();
    assert!((5_990..=6_010).contains(last_at), "{last_at}");
    assert_eq!(rig.state(1), CueState::Idle);

    for panic_all in [false, true] {
        let mut rig = rig_panicking(vec![midi(1, Some(1), fader())]);
        rig.go(0);
        assert!(!sent_until(&mut rig, 0, 500).is_empty());
        if panic_all {
            rig.at(510, Input::Panic);
        } else {
            rig.stop(510, 1);
        }
        assert!(sent_until(&mut rig, 520, 4_000).is_empty(), "{panic_all}");
    }
}

fn rig_panicking(cues: Vec<Cue>) -> Rig {
    let mut ws = ws_with(cues);
    ws.settings.panic_duration = 1.0;
    Rig::on(ws, EngineConfig::new(RATE, 10, 1).unwrap())
}

/// F16: pitch bend fades too, from its start bend to its end; a fade over no duration sends one
/// message.
#[test]
fn a_pitch_bend_fade_ends_on_its_value_and_no_duration_sends_once() {
    let bend = MidiCue {
        command: MidiCommand::PitchBend,
        bend: 8192,
        fade_to: 16383,
        ..fader()
    };
    let mut rig = midi_rig(vec![midi(1, Some(1), bend)], 10);
    let mut all = sent(&rig.go(0));
    all.extend(sent_until(&mut rig, 0, 3_000));
    assert_eq!(
        all.first().map(|(_, b)| b.clone()),
        Some(vec![0xE0, 0x00, 0x40])
    );
    assert_eq!(
        all.last().map(|(_, b)| b.clone()),
        Some(vec![0xE0, 0x7F, 0x7F])
    );

    let once = MidiCue {
        duration: 0.0,
        ..fader()
    };
    let mut rig = midi_rig(vec![midi(1, Some(1), once)], 10);
    let mut all = sent(&rig.go(0));
    all.extend(sent_until(&mut rig, 0, 1_000));
    assert_eq!(all, vec![(0, vec![0xB0, 7, 100])]);
}
