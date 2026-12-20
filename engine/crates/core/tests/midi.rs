// SPDX-License-Identifier: GPL-3.0-or-later
//! MIDI logic (TRG-02, CT-31, PB-10): reading device bytes, cue triggers, workspace controls,
//! MSC, SysEx and the MIDI cue's messages. The engine's real-device and show tests are in
//! `engine/tests/midi.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::*;
use openlab_core::*;
use uuid::Uuid;

fn voice(command: MidiCommand, channel: u8, data1: u8, data2: u8) -> VoiceMessage {
    VoiceMessage {
        command,
        channel,
        data1,
        data2,
    }
}

fn read(bytes: &[u8]) -> Vec<MidiEvent> {
    let mut out = Vec::new();
    assert_eq!(parse_midi(bytes, &mut out, 64), 0);
    out
}

#[test]
fn device_bytes_read_with_running_status_real_time_and_msc() {
    // Note on ch 1, running-status note on, a clock byte inside, then program change ch 16.
    let events = read(&[0x90, 0x3C, 0x7F, 0x3E, 0xF8, 0x00, 0xCF, 0x05]);
    assert_eq!(
        events,
        vec![
            MidiEvent::Voice(voice(MidiCommand::NoteOn, 1, 60, 127)),
            MidiEvent::Voice(voice(MidiCommand::NoteOn, 1, 62, 0)),
            MidiEvent::Voice(voice(MidiCommand::ProgramChange, 16, 5, 0)),
        ]
    );
    let go = [0xF0, 0x7F, 0x05, 0x02, 0x01, 0x01, b'2', 0xF7];
    assert_eq!(
        read(&go),
        vec![MidiEvent::Msc(MscMessage {
            device_id: 5,
            format: 1,
            command: MscCommand::Go,
            number: Some("2".into()),
            list: None,
            path: None,
        })]
    );
    let malformed = |bytes: &[u8]| match read(bytes).as_slice() {
        [
            MidiEvent::SysEx {
                malformed_msc,
                bytes: kept,
            },
        ] => {
            assert_eq!(kept.first(), Some(&0xF0), "{kept:?}");
            *malformed_msc
        }
        other => panic!("{other:?}"),
    };
    // MSC framing with a command MSC defines and openLab does not answer (0x06 SET): not for
    // openLab, not malformed. A command MSC does not define (0x63), or a known command whose
    // fields do not read, is malformed, with its device ID.
    let set = [
        0xF0, 0x7F, 0x05, 0x02, 0x01, 0x06, 0x01, 0x00, 0x7F, 0x00, 0xF7,
    ];
    assert_eq!(malformed(&set), None);
    assert_eq!(
        read(&set),
        vec![MidiEvent::SysEx {
            malformed_msc: None,
            bytes: set.to_vec()
        }]
    );
    assert_eq!(
        malformed(&[0xF0, 0x7F, 0x05, 0x02, 0x01, 0x63, 0xF7]),
        Some(5)
    );
    assert_eq!(
        malformed(&[0xF0, 0x7F, 0x05, 0x02, 0x01, 0x01, 0x31, 0x2E, 0x7F, 0xF7]),
        Some(5)
    );
    assert_eq!(malformed(&[0xF0, 0x7F, 0x09, 0x02, 0xF7]), Some(9));
    // Cut short after the device ID, or in MSC's body: malformed MSC to that ID. Another
    // SysEx cut short is dropped.
    assert_eq!(malformed(&[0xF0, 0x7F, 0x05]), Some(5));
    assert_eq!(malformed(&[0xF0, 0x7F, 0x05, 0x02, 0x01]), Some(5));
    assert_eq!(read(&[0xF0, 0x43, 0x10]), vec![]);
    assert_eq!(read(&[0xF0, 0x7F, 0x05, 0x06]), vec![]);
}

#[test]
fn a_status_byte_ends_a_sysex_and_is_read_next() {
    assert_eq!(
        read(&[
            0xF0, 0x7F, 0x05, 0x02, 0x90, 0x3C, 0x7F, 0xF0, 0x43, 0xF8, 0xF7
        ]),
        vec![
            MidiEvent::SysEx {
                malformed_msc: Some(5),
                bytes: vec![0xF0, 0x7F, 0x05, 0x02]
            },
            MidiEvent::Voice(voice(MidiCommand::NoteOn, 1, 60, 127)),
            MidiEvent::SysEx {
                malformed_msc: None,
                bytes: vec![0xF0, 0x43, 0xF7]
            },
        ]
    );
}

#[test]
fn garbage_bytes_never_panic_and_a_flood_is_bounded() {
    let mut out = Vec::new();
    let mut seed = 0x2545_f491_u32;
    let mut junk = Vec::new();
    for _ in 0..20_000 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        junk.push(seed.to_le_bytes()[0]);
    }
    parse_midi(&junk, &mut out, usize::MAX);
    // Cut-short messages and a SysEx with no end are dropped, never read past the end.
    out.clear();
    assert_eq!(parse_midi(&[0x90, 0x3C], &mut out, 8), 0);
    assert_eq!(parse_midi(&[0xF0, 0x43, 0x05], &mut out, 8), 0);
    assert!(out.is_empty());
    let flood: Vec<u8> = (0..1000).flat_map(|_| [0x90, 0x3C, 0x40]).collect();
    assert_eq!(parse_midi(&flood, &mut out, 10), 990);
    assert_eq!(out.len(), 10);
}

/// TRG-04: an MTC quarter frame is read with its data byte (a clock byte may come between); it
/// cancels running status, and one cut short by a status byte or the packet's end is dropped.
#[test]
fn mtc_quarter_frames_are_read_and_cancel_running_status() {
    assert_eq!(
        read(&[0xF1, 0x23, 0xF1, 0xF8, 0x37, 0x90, 0x3C, 0x7F]),
        vec![
            MidiEvent::Quarter(0x23),
            MidiEvent::Quarter(0x37),
            MidiEvent::Voice(voice(MidiCommand::NoteOn, 1, 60, 127)),
        ]
    );
    // Running status ends at the quarter frame: the data after it are strays.
    assert_eq!(
        read(&[0x90, 0x3C, 0x7F, 0xF1, 0x01, 0x3E, 0x00]),
        vec![
            MidiEvent::Voice(voice(MidiCommand::NoteOn, 1, 60, 127)),
            MidiEvent::Quarter(0x01),
        ]
    );
    assert_eq!(read(&[0xF1]), vec![]);
    assert_eq!(
        read(&[0xF1, 0x90, 0x3C, 0x7F]),
        vec![MidiEvent::Voice(voice(MidiCommand::NoteOn, 1, 60, 127))]
    );
}

#[test]
fn byte_matches_read_any_value_above_and_below() {
    assert_eq!("any".parse(), Ok(ByteMatch::Any));
    assert_eq!(" >0 ".parse(), Ok(ByteMatch::Above(0)));
    assert_eq!("<100".parse(), Ok(ByteMatch::Below(100)));
    assert_eq!("64".parse(), Ok(ByteMatch::Is(64)));
    assert_eq!("99999".parse(), Ok(ByteMatch::Is(255)));
    for bad in ["", ">", "x", "-1", "6 4", "=3"] {
        assert!(bad.parse::<ByteMatch>().is_err(), "{bad:?}");
    }
    assert!(ByteMatch::Above(0).matches(1) && !ByteMatch::Above(0).matches(0));
    assert!(ByteMatch::Below(100).matches(99) && !ByteMatch::Below(100).matches(100));
}

/// F7, F8: what a cue's MIDI trigger fires for.
#[test]
fn trigger_match_rules_and_channels() {
    let mut t = MidiTrigger {
        enabled: true,
        command: MidiCommand::NoteOn,
        channel: TriggerChannel::Any,
        byte1: ByteMatch::Is(1),
        byte2: ByteMatch::Above(0),
    };
    assert!(t.fires(&voice(MidiCommand::NoteOn, 1, 1, 127), Some(2)));
    // "any" hears every channel, whatever the workspace's.
    assert!(t.fires(&voice(MidiCommand::NoteOn, 9, 1, 1), Some(2)));
    assert!(!t.fires(&voice(MidiCommand::NoteOn, 1, 1, 0), None));
    assert!(t.released_by(&voice(MidiCommand::NoteOn, 1, 1, 0), None));
    assert!(t.released_by(&voice(MidiCommand::NoteOff, 1, 1, 64), None));
    assert!(!t.fires(&voice(MidiCommand::NoteOn, 1, 2, 127), None));
    // Velocity any: a note on at velocity 0 fires too (the double trigger F7 names).
    t.byte2 = ByteMatch::Any;
    assert!(t.fires(&voice(MidiCommand::NoteOn, 1, 1, 0), None));
    t.channel = TriggerChannel::Workspace;
    assert!(t.fires(&voice(MidiCommand::NoteOn, 2, 1, 5), Some(2)));
    assert!(!t.fires(&voice(MidiCommand::NoteOn, 3, 1, 5), Some(2)));
    t.channel = TriggerChannel::Channel(16);
    assert!(t.fires(&voice(MidiCommand::NoteOn, 16, 1, 5), Some(2)));
    assert!(!t.fires(&voice(MidiCommand::NoteOn, 2, 1, 5), Some(2)));
    // A one-data-byte command ignores byte 2.
    t = MidiTrigger {
        command: MidiCommand::ProgramChange,
        channel: TriggerChannel::Any,
        byte1: ByteMatch::Is(5),
        byte2: ByteMatch::Is(99),
        ..t
    };
    assert!(t.fires(&voice(MidiCommand::ProgramChange, 1, 5, 0), None));
    t.enabled = false;
    assert!(!t.fires(&voice(MidiCommand::ProgramChange, 1, 5, 0), None));
}

/// F11: workspace controls by voice message, on the workspace channel only, off when the box
/// is off.
#[test]
fn workspace_controls_answer_on_their_channel_only() {
    let mut controls = MidiControls {
        channel: Some(3),
        musical: true,
        controls: vec![
            MidiControl {
                action: OscControlAction::Go,
                command: MidiCommand::NoteOn,
                byte1: ByteMatch::Is(60),
                byte2: ByteMatch::Above(0),
            },
            MidiControl {
                action: OscControlAction::PanicAll,
                command: MidiCommand::ControlChange,
                byte1: ByteMatch::Is(7),
                byte2: ByteMatch::Any,
            },
        ],
        msc: false,
        msc_device_id: 0,
    };
    let go = voice(MidiCommand::NoteOn, 3, 60, 100);
    assert_eq!(controls.actions_for(&go), vec![OscControlAction::Go]);
    assert!(
        controls
            .actions_for(&voice(MidiCommand::NoteOn, 4, 60, 100))
            .is_empty()
    );
    assert_eq!(
        controls.actions_for(&voice(MidiCommand::ControlChange, 3, 7, 0)),
        vec![OscControlAction::PanicAll]
    );
    controls.musical = false;
    assert!(controls.actions_for(&go).is_empty());
}

/// F13: MSC device IDs and formats the workspace answers.
#[test]
fn msc_is_answered_on_its_device_id_and_the_all_call() {
    let controls = MidiControls {
        msc: true,
        msc_device_id: 5,
        ..MidiControls::default()
    };
    let msg = |device_id, format| MscMessage {
        device_id,
        format,
        command: MscCommand::Go,
        number: None,
        list: None,
        path: None,
    };
    assert!(controls.hears_msc(&msg(5, 0x01)));
    assert!(controls.hears_msc(&msg(127, 0x10)));
    assert!(!controls.hears_msc(&msg(6, 0x01)));
    // A format it does not answer (pyro).
    assert!(!controls.hears_msc(&msg(5, 0x60)));
    assert!(!MidiControls::default().hears_msc(&msg(0, 0x01)));
}

/// F15, F17, F18: the exact bytes a MIDI cue sends.
#[test]
fn midi_cue_messages_are_framed_exactly() {
    let mut cue = MidiCue::default();
    assert_eq!(cue.single_message(), Ok(vec![0x90, 60, 64]));
    cue.command = MidiCommand::ControlChange;
    cue.channel = 3;
    cue.byte1 = 7;
    cue.byte2 = 0;
    assert_eq!(cue.single_message(), Ok(vec![0xB2, 7, 0]));
    cue.command = MidiCommand::ProgramChange;
    cue.channel = 16;
    cue.byte1 = 5;
    assert_eq!(cue.single_message(), Ok(vec![0xCF, 5]));
    cue.command = MidiCommand::PitchBend;
    cue.channel = 1;
    cue.bend = 8192;
    assert_eq!(cue.single_message(), Ok(vec![0xE0, 0x00, 0x40]));
    // A fade over no duration sends its end value once.
    cue.command = MidiCommand::ControlChange;
    cue.fade = true;
    cue.fade_to = 100;
    assert_eq!(cue.single_message(), Ok(vec![0xB0, 5, 100]));

    let msc = MidiCue {
        message_type: MidiMessageType::Msc,
        msc_format: 0x01,
        msc_command: MscCommand::Go,
        msc_device_id: 3,
        q_number: "12".into(),
        q_list: "2".into(),
        ..MidiCue::default()
    };
    let bytes = msc.single_message().unwrap();
    assert_eq!(
        bytes,
        vec![
            0xF0, 0x7F, 3, 0x02, 0x01, 0x01, b'1', b'2', 0x00, b'2', 0xF7
        ]
    );
    assert_eq!(MscMessage::parse(&bytes), Some(msc.msc()));

    let sysex = MidiCue {
        message_type: MidiMessageType::Sysex,
        sysex: "43 10 3E 0D".into(),
        ..MidiCue::default()
    };
    assert_eq!(
        sysex.single_message(),
        Ok(vec![0xF0, 0x43, 0x10, 0x3E, 0x0D, 0xF7])
    );
}

/// F18: what a SysEx text may hold.
#[test]
fn sysex_text_problems() {
    assert_eq!(parse_sysex("43103e0d"), Ok(vec![0x43, 0x10, 0x3E, 0x0D]));
    assert_eq!(parse_sysex("  "), Err(SysExProblem::Empty));
    assert_eq!(parse_sysex("4G"), Err(SysExProblem::InvalidCharacters));
    assert_eq!(parse_sysex("431"), Err(SysExProblem::OddDigits));
    assert_eq!(parse_sysex("4 3"), Err(SysExProblem::OddDigits));
    assert_eq!(parse_sysex("43 80"), Err(SysExProblem::StatusByte));
    assert_eq!(parse_sysex("F0 43 F7"), Err(SysExProblem::StatusByte));
    assert_eq!(parse_sysex(&"00".repeat(1025)), Err(SysExProblem::TooLong));
    assert_eq!(parse_sysex(&"00".repeat(1024)).map(|b| b.len()), Ok(1024));
}

/// F16: a controller fade rises from its start to its end, never past 127.
#[test]
fn controller_fade_values_rise_and_stay_in_range() {
    let cue = MidiCue {
        command: MidiCommand::ControlChange,
        byte2: 0,
        fade: true,
        duration: 2.0,
        fade_to: 100,
        ..MidiCue::default()
    };
    assert!(cue.is_timed());
    let curve = cue.curve();
    let values: Vec<u16> = (0..=60)
        .map(|i| cue.value_at(&curve, f64::from(i) / 60.0))
        .collect();
    assert_eq!(values.first(), Some(&0));
    assert_eq!(values.last(), Some(&100));
    assert!(values.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(cue.value_at(&curve, 7.0), 100);
    let bend = MidiCue {
        command: MidiCommand::PitchBend,
        bend: 0,
        fade_to: 16383,
        ..cue.clone()
    };
    let top = bend.voice_with(bend.value_at(&bend.curve(), 1.0));
    assert_eq!(top.bytes(), vec![0xE0, 0x7F, 0x7F]);
    let pressure = MidiCue {
        command: MidiCommand::ChannelPressure,
        byte1: 10,
        ..cue
    };
    assert_eq!(pressure.voice_with(90).bytes(), vec![0xD0, 90]);
}

// ----- Validation on every path that makes or changes MIDI data -----

fn midi_id(n: u128) -> MidiPatchId {
    MidiPatchId(Uuid::from_u128(n))
}

fn midi_cue(n: u128, message: MidiCue) -> Cue {
    cue(
        n,
        CueKind::Midi {
            patch: Some(midi_id(1)),
            message: Box::new(message),
        },
    )
}

fn ws_with_patch(cues: Vec<Cue>) -> Workspace {
    let mut ws = workspace(cues);
    ws.midi_patches.push(MidiPatch {
        id: midi_id(1),
        name: "Desk".into(),
        device: Some("Port 1".into()),
    });
    ws
}

fn fields(json: serde_json::Value) -> CueProperty {
    CueProperty::KindFields {
        value: json.as_object().unwrap().clone(),
    }
}

/// F18, F15: an edit puts no MIDI value out of range; a SysEx that does not parse is kept and
/// shows the cue broken (as QLab keeps what was typed).
#[test]
fn cue_edits_refuse_values_out_of_range() {
    let mut ws = ws_with_patch(vec![midi_cue(1, MidiCue::default())]);
    for bad in [
        serde_json::json!({"channel": 17}),
        serde_json::json!({"channel": 0}),
        serde_json::json!({"byte1": 128}),
        serde_json::json!({"bend": 16384}),
        serde_json::json!({"fade_to": 128}),
        serde_json::json!({"msc_device_id": 128}),
        serde_json::json!({"msc_format": 0}),
        serde_json::json!({"q_number": "x".repeat(33)}),
        serde_json::json!({"q_list": "é"}),
        serde_json::json!({"duration": -1.0}),
        serde_json::json!({"sysex": "0".repeat(MAX_SYSEX_TEXT + 1)}),
    ] {
        let before = ws.clone();
        let result = ws.apply(Command::SetCueProperty {
            id: cue_id(1),
            property: fields(bad.clone()),
        });
        assert!(result.is_err(), "{bad}");
        assert_eq!(ws, before, "{bad}");
    }
    ws.apply(Command::SetCueProperty {
        id: cue_id(1),
        property: fields(serde_json::json!({"message_type": "sysex", "sysex": "4G"})),
    })
    .unwrap();
    ws.apply(Command::SetCueProperty {
        id: cue_id(1),
        property: fields(serde_json::json!({"msc_device_id": 127, "q_number": "1.0"})),
    })
    .unwrap();
    ws.apply(Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Duration { value: 2.0 },
    })
    .unwrap();
    let CueKind::Midi { message, .. } = &ws.cue_lists[0].cues[0].kind else {
        panic!()
    };
    assert_eq!(message.duration, 2.0);
}

/// TRG-02: a trigger with a bad channel or byte, or a pitch bend, is refused by the edit.
#[test]
fn trigger_edits_refuse_what_cannot_be_matched() {
    let mut ws = ws_with_patch(vec![memo(1)]);
    let good = MidiTrigger {
        enabled: true,
        command: MidiCommand::ControlChange,
        channel: TriggerChannel::Channel(16),
        byte1: ByteMatch::Is(7),
        byte2: ByteMatch::Below(127),
    };
    for bad in [
        MidiTrigger {
            channel: TriggerChannel::Channel(17),
            ..good
        },
        MidiTrigger {
            byte1: ByteMatch::Above(200),
            ..good
        },
        MidiTrigger {
            command: MidiCommand::PitchBend,
            ..good
        },
    ] {
        let mut triggers = ws.cue_lists[0].cues[0].triggers.clone();
        triggers.midi = bad;
        let result = ws.apply(Command::SetCueProperty {
            id: cue_id(1),
            property: CueProperty::Triggers { value: triggers },
        });
        assert!(result.is_err(), "{bad:?}");
    }
    let mut triggers = ws.cue_lists[0].cues[0].triggers.clone();
    triggers.midi = good;
    ws.apply(Command::SetCueProperty {
        id: cue_id(1),
        property: CueProperty::Triggers { value: triggers },
    })
    .unwrap();
}

/// F11, F13: the workspace's MIDI controls refuse a channel, device ID or byte out of range and
/// an action given twice.
#[test]
fn midi_control_settings_refuse_bad_values() {
    let mut ws = ws_with_patch(vec![]);
    let row = MidiControl {
        action: OscControlAction::Go,
        command: MidiCommand::NoteOn,
        byte1: ByteMatch::Is(60),
        byte2: ByteMatch::Any,
    };
    let good = MidiControls {
        channel: Some(3),
        musical: true,
        controls: vec![row],
        msc: true,
        msc_device_id: 126,
    };
    for bad in [
        MidiControls {
            channel: Some(17),
            ..good.clone()
        },
        MidiControls {
            msc_device_id: 127,
            ..good.clone()
        },
        MidiControls {
            controls: vec![row, row],
            ..good.clone()
        },
        MidiControls {
            controls: vec![MidiControl {
                command: MidiCommand::PitchBend,
                ..row
            }],
            ..good.clone()
        },
        MidiControls {
            controls: vec![MidiControl {
                byte2: ByteMatch::Is(128),
                ..row
            }],
            ..good.clone()
        },
    ] {
        let result = ws.apply(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::MidiControls {
                value: Box::new(bad.clone()),
            },
        });
        assert!(result.is_err(), "{bad:?}");
    }
    let undo = ws
        .apply(Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::MidiControls {
                value: Box::new(good.clone()),
            },
        })
        .unwrap();
    assert_eq!(ws.settings.midi_controls, good);
    ws.apply(undo).unwrap();
    assert!(ws.settings.midi_controls.is_off());
}

/// CT-31 patches: add, rename, set the device, move and remove, each undone; a patch a cue
/// uses is not removed unless asked; a bad device name is refused.
#[test]
fn midi_patch_commands_edit_and_undo() {
    let mut ws = ws_with_patch(vec![midi_cue(1, MidiCue::default())]);
    let second = MidiPatch {
        id: midi_id(2),
        name: "Synth".into(),
        device: None,
    };
    let undo_add = ws
        .apply(Command::AddMidiPatch {
            index: 1,
            patch: second.clone(),
        })
        .unwrap();
    assert!(
        ws.apply(Command::AddMidiPatch {
            index: 0,
            patch: second.clone(),
        })
        .is_err(),
        "same id twice"
    );
    for device in ["", "a\nb"] {
        assert!(
            ws.apply(Command::SetMidiPatchProperty {
                id: midi_id(2),
                property: MidiPatchProperty::Device {
                    value: Some(device.into()),
                },
            })
            .is_err()
        );
    }
    assert!(
        ws.apply(Command::SetMidiPatchProperty {
            id: midi_id(2),
            property: MidiPatchProperty::Device {
                value: Some("x".repeat(256)),
            },
        })
        .is_err()
    );
    let undo_device = ws
        .apply(Command::SetMidiPatchProperty {
            id: midi_id(2),
            property: MidiPatchProperty::Device {
                value: Some("Port 2".into()),
            },
        })
        .unwrap();
    ws.apply(Command::MoveMidiPatch {
        id: midi_id(2),
        index: 0,
    })
    .unwrap();
    assert_eq!(ws.midi_patches[0].device.as_deref(), Some("Port 2"));
    assert!(matches!(
        ws.apply(Command::RemoveMidiPatch {
            id: midi_id(1),
            even_if_used: false,
        }),
        Err(CommandError::MidiPatchInUse { .. })
    ));
    ws.apply(Command::RemoveMidiPatch {
        id: midi_id(1),
        even_if_used: true,
    })
    .unwrap();
    assert_eq!(ws.midi_patches.len(), 1);
    ws.apply(undo_device).unwrap();
    assert_eq!(ws.midi_patches[0].device, None);
    ws.apply(undo_add).unwrap();
    assert!(ws.midi_patches.is_empty());
}

/// F21: everything MIDI round-trips through save and load; a show with bad MIDI values opens,
/// each put right with a warning, and a patch's absent device keeps its name.
#[test]
fn midi_saves_and_loads_and_bad_values_load_repaired() {
    let mut c = midi_cue(1, MidiCue::default());
    c.triggers.midi = MidiTrigger {
        enabled: true,
        command: MidiCommand::NoteOn,
        channel: TriggerChannel::Any,
        byte1: ByteMatch::Is(1),
        byte2: ByteMatch::Above(0),
    };
    let mut ws = ws_with_patch(vec![c]);
    ws.settings.midi_controls = MidiControls {
        channel: Some(2),
        musical: true,
        controls: Vec::new(),
        msc: true,
        msc_device_id: 5,
    };
    ws.settings.log_midi_in = true;
    let loaded = load_show(&save_show(&ws).unwrap()).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    assert_eq!(loaded.workspace, ws);

    let mut doc: serde_json::Value = serde_json::from_str(&show_text(&ws)).unwrap();
    let w = &mut doc["workspace"];
    w["settings"]["midi_controls"]["channel"] = 40.into();
    w["settings"]["midi_controls"]["msc_device_id"] = 200.into();
    let cue = &mut w["cue_lists"][0]["cues"][0];
    cue["triggers"]["midi"]["channel"] = 99.into();
    cue["triggers"]["midi"]["byte1"] = "400".into();
    cue["kind"]["channel"] = 0.into();
    cue["kind"]["bend"] = 60_000.into();
    cue["kind"]["q_number"] = "x".repeat(40).into();
    cue["kind"]["message_type"] = "sysex".into();
    cue["kind"]["sysex"] = "zz".into();
    let loaded = load_show(&doc.to_string()).unwrap();
    assert!(loaded.warnings.len() >= 3, "{:?}", loaded.warnings);
    let w = &loaded.workspace;
    assert_eq!(w.settings.midi_controls.channel, None);
    assert_eq!(w.settings.midi_controls.msc_device_id, MAX_MSC_LISTEN_ID);
    let cue = &w.cue_lists[0].cues[0];
    assert_eq!(cue.triggers.midi.channel, TriggerChannel::Workspace);
    assert_eq!(cue.triggers.midi.byte1, ByteMatch::Is(127));
    let CueKind::Midi { message, .. } = &cue.kind else {
        panic!()
    };
    assert_eq!((message.channel, message.bend), (1, PITCH_BEND_MAX));
    assert_eq!(message.q_number.len(), MAX_MSC_FIELD);
    // Kept as typed: the cue shows broken when the engine checks it.
    assert_eq!(message.sysex, "zz");
    assert_eq!(w.midi_patches[0].device.as_deref(), Some("Port 1"));
}

/// Paste and duplicate take the same checks: a pasted MIDI cue with a value out of range is
/// refused.
#[test]
fn a_pasted_midi_cue_out_of_range_is_refused() {
    let mut ws = ws_with_patch(vec![]);
    let bad = midi_cue(
        7,
        MidiCue {
            channel: 30,
            ..MidiCue::default()
        },
    );
    let result = ws.apply(Command::AddCue {
        at: Position {
            list: list_id(1),
            parent: None,
            index: 0,
        },
        cue: bad,
        auto_number: false,
    });
    assert!(result.is_err());
    assert!(ws.cue_lists[0].cues.is_empty());
}
