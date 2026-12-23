// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! MIDI through the control loop and the MIDI thread (TRG-02, CT-31, PB-10), on virtual MIDI
//! devices: what reaches an output device, what a message from an input device does, devices
//! that leave and come back, the overrides, capture and the log. Sample time is virtual; the
//! only real-time waits are the offline driver's bounded ones for the MIDI thread.

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, ErrorCode, LogEntry, LogKind, LogLevel, OkBody, Outcome, Request, ResultData,
    ServerMessage, TransportAction,
};
use openlab_core::{
    ByteMatch, Cue, CueKind, CueList, CueListId, CueProblem, CueState, MidiCommand, MidiControl,
    MidiControls, MidiCue, MidiMessageType, MidiOverrides, MidiPatch, MidiPatchId, MidiTrigger,
    MscCommand, OscControlAction, TriggerChannel, VoiceMessage, Workspace,
};
use openlab_engine::control::midi::{
    MAX_MIDI_WAITING, MIDI_EVENTS_PER_TURN, MidiConfig, VirtualMidi,
};
use openlab_engine::control::offline::OfflineShow;
use uuid::Uuid;

fn desk() -> MidiPatchId {
    MidiPatchId(Uuid::from_u128(0xD5))
}

fn midi_cue(n: u128, message: MidiCue) -> Cue {
    cue(
        n,
        CueKind::Midi {
            patch: Some(desk()),
            message: Box::new(message),
        },
    )
}

fn note_on() -> MidiCue {
    MidiCue::default()
}

/// A trigger on note on `note` at velocity 127, any channel.
fn triggered(mut c: Cue, note: u8) -> Cue {
    c.triggers.midi = MidiTrigger {
        enabled: true,
        command: MidiCommand::NoteOn,
        channel: TriggerChannel::Any,
        byte1: ByteMatch::Is(note),
        byte2: ByteMatch::Is(127),
    };
    c
}

fn memo(n: u128) -> Cue {
    cue(n, CueKind::Memo)
}

fn wait(n: u128) -> Cue {
    cue(n, CueKind::Wait { duration: 10.0 })
}

/// A show of `cues` with the MIDI patch "Desk" on the output "Desk", on `midi`'s devices, after
/// `setup`; the MIDI thread's first lists are in.
fn midi_show(
    cues: Vec<Cue>,
    midi: &VirtualMidi,
    setup: impl FnOnce(&mut Workspace),
) -> OfflineShow {
    let mut ws = workspace(cues);
    ws.midi_patches = vec![MidiPatch {
        id: desk(),
        name: "Desk".into(),
        device: Some("Desk".into()),
    }];
    setup(&mut ws);
    let mut c = config(&ws);
    c.midi = MidiConfig::Virtual(midi.clone());
    let mut s = show_with(ws, c);
    assert!(s.wait_for(|c| c.midi_listed().is_some()));
    s.take_outbound();
    s
}

fn devices() -> VirtualMidi {
    VirtualMidi::with(&["Keys"], &["Desk"])
}

/// What the outputs were sent once the MIDI thread is done.
fn sent(s: &mut OfflineShow, midi: &VirtualMidi) -> Vec<(String, Vec<u8>)> {
    assert!(s.wait_for(|c| c.midi_busy() == 0));
    midi.take_sent()
}

/// `bytes` played into the input "Keys" and handled.
fn play(s: &mut OfflineShow, midi: &VirtualMidi, bytes: &[u8]) {
    assert!(midi.receive("Keys", bytes));
    s.tick();
}

fn request(s: &mut OfflineShow, request: Request) -> Vec<ServerMessage> {
    let id = s.request_id();
    s.send(ClientMessage::Request { id, request })
}

fn overrides(s: &mut OfflineShow, midi: MidiOverrides) {
    request(
        s,
        Request::SetOutputOverrides {
            network_disabled: false,
            timecode_disabled: false,
            midi,
        },
    );
}

fn log(s: &OfflineShow) -> Vec<LogEntry> {
    s.control().show_log().tail(500)
}

fn state(s: &OfflineShow, n: u128) -> CueState {
    s.control().engine().state(id(n))
}

fn playhead(s: &OfflineShow) -> Option<openlab_core::CueId> {
    s.control().engine().playhead(list_id())
}

#[test]
fn midi_devices_are_listed_and_a_change_is_told_to_every_client() {
    let midi = devices();
    let mut s = midi_show(vec![], &midi, |_| {});
    let replies = request(&mut s, Request::ListMidiDevices);
    assert!(replies.iter().any(|m| matches!(
        m,
        ServerMessage::Result {
            outcome: Outcome::Ok(OkBody {
                data: Some(ResultData::MidiDevices { inputs, outputs }),
                ..
            }),
            ..
        } if *inputs == ["Keys"] && *outputs == ["Desk"]
    )));
    midi.plug_output("Synth");
    assert!(s.wait_for(|c| {
        c.midi_listed()
            .is_some_and(|(_, o)| o.contains(&"Synth".to_owned()))
    }));
    assert!(s.take_outbound().iter().any(|m| matches!(
        m,
        ServerMessage::MidiDevices { outputs, .. } if *outputs == ["Desk", "Synth"]
    )));
}

#[test]
fn a_new_workspace_gets_one_midi_patch_per_output() {
    let midi = VirtualMidi::with(&[], &["Desk", "IAC Bus 1"]);
    let mut s = midi_show(vec![], &midi, |_| {});
    let doc = s.open_doc(openlab_engine::control::DocSource::New).unwrap();
    let ws = s.control().doc(doc).unwrap().workspace();
    let patches: Vec<(&str, Option<&str>)> = ws
        .midi_patches
        .iter()
        .map(|p| (p.name.as_str(), p.device.as_deref()))
        .collect();
    assert_eq!(
        patches,
        [("Desk", Some("Desk")), ("IAC Bus 1", Some("IAC Bus 1"))]
    );
}

#[test]
fn go_sends_the_exact_bytes_once_and_send_message_leaves_the_playhead() {
    let midi = devices();
    let mut s = midi_show(vec![midi_cue(1, note_on()), memo(2)], &midi, |_| {});
    s.transport(TransportAction::Preview {
        cue: id(1),
        audition: false,
    });
    assert_eq!(
        sent(&mut s, &midi),
        [("Desk".to_owned(), vec![0x90, 60, 64])]
    );
    assert_eq!(playhead(&s), Some(id(1)));
    go(&mut s);
    s.run(BLOCK);
    assert_eq!(
        sent(&mut s, &midi),
        [("Desk".to_owned(), vec![0x90, 60, 64])]
    );
    assert_eq!(playhead(&s), Some(id(2)));
}

#[test]
fn an_output_unplugged_mid_show_breaks_its_cues_until_it_comes_back() {
    let midi = devices();
    let mut s = midi_show(
        vec![wait(1), midi_cue(2, note_on()), midi_cue(3, note_on())],
        &midi,
        |_| {},
    );
    go(&mut s);
    s.run(BLOCK);
    midi.unplug("Desk");
    assert!(s.wait_for(|c| !c.engine().problems(id(2)).is_empty()));
    assert_eq!(
        s.control().engine().problems(id(2)),
        [CueProblem::MidiDeviceMissing {
            patch: desk(),
            device: Some("Desk".into())
        }]
    );
    assert!(
        log(&s).iter().any(
            |e| e.level == LogLevel::Warn && e.message.contains("MIDI output \"Desk\" is gone")
        )
    );
    // The show goes on: the Wait still runs, GO on the broken cue sends nothing.
    assert_eq!(state(&s, 1), CueState::Running);
    go(&mut s);
    s.run(BLOCK);
    assert!(sent(&mut s, &midi).is_empty());
    midi.plug_output("Desk");
    assert!(s.wait_for(|c| c.engine().problems(id(3)).is_empty()));
    s.transport(TransportAction::Start {
        cue: id(3),
        audition: false,
    });
    s.run(BLOCK);
    assert_eq!(
        sent(&mut s, &midi),
        [("Desk".to_owned(), vec![0x90, 60, 64])]
    );
}

#[test]
fn a_cue_trigger_fires_its_cue_once_and_leaves_the_playhead() {
    let midi = devices();
    let mut s = midi_show(vec![memo(1), triggered(wait(2), 1)], &midi, |_| {});
    play(&mut s, &midi, &[0x93, 1, 127]);
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(playhead(&s), Some(id(1)));
    // Another note, another velocity: nothing.
    play(&mut s, &midi, &[0x90, 2, 127, 0x90, 1, 100]);
    assert!(
        log(&s)
            .iter()
            .filter(|e| e.kind == LogKind::Trigger)
            .count()
            == 1
    );
}

#[test]
fn an_input_that_comes_back_fires_its_trigger_again_without_a_reopen() {
    let midi = devices();
    let mut s = midi_show(vec![memo(1), triggered(memo(2), 1)], &midi, |_| {});
    midi.unplug("Keys");
    assert!(s.wait_for(|c| c.midi_listed().is_some_and(|(i, _)| i.is_empty())));
    assert!(!midi.receive("Keys", &[0x90, 1, 127]));
    midi.plug_input("Keys");
    assert!(s.wait_for(|_| midi.input_open("Keys")));
    play(&mut s, &midi, &[0x90, 1, 127]);
    let starts = log(&s)
        .iter()
        .filter(|e| e.kind == LogKind::CueStart && e.cue == Some(id(2)))
        .count();
    assert_eq!(starts, 1);
}

fn trigger(mut c: Cue, command: MidiCommand, channel: TriggerChannel, b1: &str, b2: &str) -> Cue {
    c.triggers.midi = MidiTrigger {
        enabled: true,
        command,
        channel,
        byte1: b1.parse().unwrap(),
        byte2: b2.parse().unwrap(),
    };
    c
}

#[test]
fn trigger_match_rules_above_below_any_and_the_velocity_zero_double_trigger() {
    let midi = devices();
    let mut any_velocity = trigger(
        wait(2),
        MidiCommand::NoteOn,
        TriggerChannel::Any,
        "1",
        "any",
    );
    any_velocity.second_trigger = openlab_core::SecondTrigger::HardStop;
    let mut above_zero = trigger(wait(3), MidiCommand::NoteOn, TriggerChannel::Any, "2", ">0");
    above_zero.second_trigger = openlab_core::SecondTrigger::HardStop;
    above_zero.second_trigger_on_release = true;
    let below = trigger(
        wait(4),
        MidiCommand::ControlChange,
        TriggerChannel::Any,
        "<10",
        "any",
    );
    let mut s = midi_show(
        vec![memo(1), any_velocity, above_zero, below],
        &midi,
        |_| {},
    );
    // Velocity any: the key's velocity-0 note on is a second trigger, as QLab warns.
    play(&mut s, &midi, &[0x90, 1, 100]);
    assert_eq!(state(&s, 2), CueState::Running);
    play(&mut s, &midi, &[0x90, 1, 0]);
    s.run(BLOCK);
    assert_eq!(state(&s, 2), CueState::Idle);
    // Above 0: velocity 0 does not fire it; it is the key's release.
    play(&mut s, &midi, &[0x90, 2, 0]);
    assert_eq!(state(&s, 3), CueState::Idle);
    play(&mut s, &midi, &[0x90, 2, 1]);
    assert_eq!(state(&s, 3), CueState::Running);
    play(&mut s, &midi, &[0x90, 2, 0]);
    s.run(BLOCK);
    assert_eq!(
        state(&s, 3),
        CueState::Idle,
        "released: second trigger on release"
    );
    // Below 10: controller 10 does not, 9 does.
    play(&mut s, &midi, &[0xB0, 10, 5]);
    assert_eq!(state(&s, 4), CueState::Idle);
    play(&mut s, &midi, &[0xB0, 9, 5]);
    assert_eq!(state(&s, 4), CueState::Running);
}

#[test]
fn trigger_types_program_pressure_and_a_set_channel() {
    let midi = devices();
    let program = trigger(
        wait(2),
        MidiCommand::ProgramChange,
        TriggerChannel::Channel(5),
        "7",
        "any",
    );
    let pressure = trigger(
        wait(3),
        MidiCommand::ChannelPressure,
        TriggerChannel::Any,
        ">100",
        "any",
    );
    let note_off = trigger(
        wait(4),
        MidiCommand::NoteOff,
        TriggerChannel::Any,
        "60",
        "any",
    );
    let mut s = midi_show(vec![memo(1), program, pressure, note_off], &midi, |_| {});
    play(&mut s, &midi, &[0xC5, 7]); // channel 6
    assert_eq!(state(&s, 2), CueState::Idle);
    play(&mut s, &midi, &[0xC4, 7]); // channel 5
    assert_eq!(state(&s, 2), CueState::Running);
    play(&mut s, &midi, &[0xD0, 100]);
    assert_eq!(state(&s, 3), CueState::Idle);
    play(&mut s, &midi, &[0xD0, 101]);
    assert_eq!(state(&s, 3), CueState::Running);
    play(&mut s, &midi, &[0x80, 60, 0]);
    assert_eq!(state(&s, 4), CueState::Running);
}

#[test]
fn a_trigger_on_the_workspace_channel_hears_that_channel_only() {
    let midi = devices();
    let mut c = wait(2);
    c.triggers.midi = MidiTrigger {
        enabled: true,
        command: MidiCommand::ControlChange,
        channel: TriggerChannel::Workspace,
        byte1: ByteMatch::Is(7),
        byte2: ByteMatch::Above(0),
    };
    let mut s = midi_show(vec![memo(1), c], &midi, |ws| {
        ws.settings.midi_controls.channel = Some(2);
    });
    play(&mut s, &midi, &[0xB2, 7, 100]);
    assert_eq!(
        state(&s, 2),
        CueState::Idle,
        "channel 3 is not the workspace's"
    );
    play(&mut s, &midi, &[0xB1, 7, 100]);
    assert_eq!(state(&s, 2), CueState::Running);
}

#[test]
fn capture_takes_the_next_message_and_is_refused_in_show_mode() {
    let midi = devices();
    let mut s = midi_show(vec![memo(1), triggered(wait(2), 1)], &midi, |_| {});
    request(&mut s, Request::SetMidiCapture { on: true });
    s.take_outbound();
    play(&mut s, &midi, &[0x90, 1, 127]);
    let out = s.take_outbound();
    assert!(out.iter().any(|m| matches!(
        m,
        ServerMessage::MidiCaptured { message } if *message == VoiceMessage {
            command: MidiCommand::NoteOn, channel: 1, data1: 1, data2: 127
        }
    )));
    // Any channel is taken, whatever the workspace listens on: the client judges it.
    let keys = devices();
    let mut other = midi_show(vec![memo(1)], &keys, |ws| {
        ws.settings.midi_controls.channel = Some(3);
    });
    request(&mut other, Request::SetMidiCapture { on: true });
    other.take_outbound();
    play(&mut other, &keys, &[0x94, 9, 10]);
    assert!(other.take_outbound().iter().any(|m| matches!(
        m,
        ServerMessage::MidiCaptured { message } if message.channel == 5 && message.data1 == 9
    )));
    drop(other);
    // Taken by the capture: the trigger did not fire. The wait is over: the next one fires.
    assert_eq!(state(&s, 2), CueState::Idle);
    play(&mut s, &midi, &[0x90, 1, 127]);
    assert_eq!(state(&s, 2), CueState::Running);
    // A second click cancels.
    request(&mut s, Request::SetMidiCapture { on: true });
    request(&mut s, Request::SetMidiCapture { on: false });
    assert_eq!(s.control().snapshot().document.midi_capture, None);
    request(&mut s, Request::SetShowMode { on: true });
    let refused = request(&mut s, Request::SetMidiCapture { on: true });
    assert!(refused.iter().any(|m| matches!(
        m,
        ServerMessage::Result { outcome: Outcome::Error(e), .. } if e.code == ErrorCode::CommandRefused
    )));
}

#[test]
fn triggers_fire_in_show_mode_and_while_the_cue_plays() {
    let midi = devices();
    let mut target = triggered(wait(2), 1);
    target.second_trigger = openlab_core::SecondTrigger::Stop;
    let mut s = midi_show(vec![memo(1), target], &midi, |_| {});
    request(&mut s, Request::SetShowMode { on: true });
    play(&mut s, &midi, &[0x90, 1, 127]);
    assert_eq!(state(&s, 2), CueState::Running);
    play(&mut s, &midi, &[0x90, 1, 127]);
    s.run(BLOCK * 4);
    assert_eq!(state(&s, 2), CueState::Idle, "the second trigger stops it");
}

fn control(action: OscControlAction, command: MidiCommand, byte1: u8) -> MidiControl {
    MidiControl {
        action,
        command,
        byte1: ByteMatch::Is(byte1),
        byte2: ByteMatch::Any,
    }
}

#[test]
fn workspace_controls_run_by_note_controller_and_program_on_their_channel() {
    let midi = devices();
    let mut s = midi_show(vec![wait(1), wait(2), wait(3)], &midi, |ws| {
        ws.settings.midi_controls = MidiControls {
            channel: Some(3),
            musical: true,
            controls: vec![
                control(OscControlAction::Go, MidiCommand::NoteOn, 60),
                control(
                    OscControlAction::PlayheadNext,
                    MidiCommand::ControlChange,
                    20,
                ),
                control(OscControlAction::PanicAll, MidiCommand::ProgramChange, 9),
                control(OscControlAction::PauseAll, MidiCommand::NoteOff, 61),
                control(OscControlAction::ResumeAll, MidiCommand::NoteOff, 62),
            ],
            msc: false,
            msc_device_id: 0,
        };
    });
    // Status 0x92 is channel 3.
    play(&mut s, &midi, &[0x92, 4, 1]); // nothing set for it
    play(&mut s, &midi, &[0x92, 60, 100]);
    assert_eq!(state(&s, 1), CueState::Running);
    // Channel 4 is not the workspace's channel 3.
    play(&mut s, &midi, &[0x93, 60, 100]);
    assert_eq!(state(&s, 2), CueState::Idle);
    play(&mut s, &midi, &[0xB2, 20, 127]);
    assert_eq!(playhead(&s), Some(id(3)));
    play(&mut s, &midi, &[0x82, 61, 0]);
    assert_eq!(state(&s, 1), CueState::Paused);
    play(&mut s, &midi, &[0x82, 62, 0]);
    assert_eq!(state(&s, 1), CueState::Running);
    play(&mut s, &midi, &[0xC2, 9]);
    s.run(u64::from(RATE) * 6);
    assert_eq!(state(&s, 1), CueState::Idle, "panicked");
    // The box off silences them all.
    let mut controls = s.control().workspace().settings.midi_controls.clone();
    controls.musical = false;
    let id = s.request_id();
    s.send(ClientMessage::Command {
        id,
        command: Box::new(openlab_core::Command::SetWorkspaceSetting {
            setting: openlab_core::WorkspaceSetting::MidiControls {
                value: Box::new(controls),
            },
        }),
        coalesce: None,
    });
    play(&mut s, &midi, &[0x92, 60, 100]);
    assert_eq!(state(&s, 3), CueState::Idle);
}

/// The audition rows of the MIDI controls audition, in Show Mode too: Audition GO the cue standing
/// by, moving the playhead on, Audition Preview the one then standing by, which stays there.
/// Nothing runs in the show, whose GO row and cue triggers still do with always audition on. A cue
/// with a picture is not auditioned, and the log says why.
#[test]
fn the_audition_controls_audition_and_the_others_stay_in_the_show() {
    let midi = devices();
    let file = wav(&dc(40_000, 0.5));
    let text = CueKind::Text {
        stage: None,
        geometry: Default::default(),
        style: Default::default(),
        picture: Default::default(),
    };
    let cues = vec![
        audio(1, &file, 0),
        audio(2, &file, 0),
        cue(3, text),
        triggered(wait(4), 70),
    ];
    let mut s = midi_show(cues, &midi, |ws| {
        ws.settings.midi_controls = MidiControls {
            channel: Some(1),
            musical: true,
            controls: vec![
                control(OscControlAction::AuditionGo, MidiCommand::NoteOn, 60),
                control(OscControlAction::AuditionPreview, MidiCommand::NoteOn, 61),
                control(OscControlAction::Go, MidiCommand::NoteOn, 62),
            ],
            msc: false,
            msc_device_id: 0,
        };
    });
    request(&mut s, Request::SetShowMode { on: true });
    play(&mut s, &midi, &[0x90, 60, 100]);
    play(&mut s, &midi, &[0x90, 61, 100]);
    let engine = s.control().engine();
    let tried: Vec<_> = engine.auditioning().collect();
    assert_eq!(tried, vec![id(1), id(2)]);
    let running = engine.cue_states().any(|(_, state)| state.is_active());
    assert!(!running, "something runs in the show");
    assert_eq!(playhead(&s), Some(id(2)));
    request(&mut s, Request::SetAlwaysAudition { on: true });
    play(&mut s, &midi, &[0x90, 62, 100]);
    play(&mut s, &midi, &[0x90, 70, 127]);
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(state(&s, 4), CueState::Running);
    assert_eq!(playhead(&s), Some(id(3)));
    for note in [60, 61] {
        play(&mut s, &midi, &[0x90, note, 100]);
    }
    assert_eq!(playhead(&s), Some(id(3)));
    let warned = (log(&s).iter())
        .filter(|e| e.level == LogLevel::Warn && e.message.contains("cannot audition"))
        .count();
    assert_eq!(warned, 2);
}

fn msc(device: u8, command: u8, fields: &[&[u8]]) -> Vec<u8> {
    let mut b = vec![0xF0, 0x7F, device, 0x02, 0x01, command];
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            b.push(0);
        }
        b.extend_from_slice(f);
    }
    b.push(0xF7);
    b
}

#[test]
fn msc_go_stop_resume_and_the_playhead_answer_their_device_id() {
    let midi = devices();
    let numbered = |n: u128, number: &str| {
        let mut c = wait(n);
        c.number = Some(number.into());
        c
    };
    let cues = vec![numbered(1, "1"), numbered(2, "2"), numbered(3, "1.0")];
    let mut s = midi_show(cues, &midi, |ws| {
        ws.settings.midi_controls.msc = true;
        ws.settings.midi_controls.msc_device_id = 5;
    });
    // Another device ID: nothing.
    play(&mut s, &midi, &msc(6, 0x01, &[]));
    assert_eq!(state(&s, 1), CueState::Idle);
    // GO "2": that cue only, the playhead stays.
    play(&mut s, &midi, &msc(5, 0x01, &[b"2"]));
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(playhead(&s), Some(id(1)));
    // "1" is not "1.0".
    play(&mut s, &midi, &msc(127, 0x01, &[b"1.0"]));
    assert_eq!(
        (state(&s, 1), state(&s, 3)),
        (CueState::Idle, CueState::Running)
    );
    // STOP with no number pauses all; RESUME "2" resumes that one.
    play(&mut s, &midi, &msc(5, 0x02, &[]));
    assert_eq!(
        (state(&s, 2), state(&s, 3)),
        (CueState::Paused, CueState::Paused)
    );
    play(&mut s, &midi, &msc(5, 0x03, &[b"2"]));
    assert_eq!(
        (state(&s, 2), state(&s, 3)),
        (CueState::Running, CueState::Paused)
    );
    // GO: the playhead's cue.
    play(&mut s, &midi, &msc(5, 0x01, &[]));
    assert_eq!(state(&s, 1), CueState::Running);
    // STANDBY+ and -.
    play(&mut s, &midi, &msc(5, 0x11, &[]));
    let after_go = playhead(&s);
    play(&mut s, &midi, &msc(5, 0x12, &[]));
    assert_ne!(playhead(&s), after_go);
    // ALL_OFF panics; malformed MSC is a warning, nothing else.
    play(&mut s, &midi, &msc(5, 0x08, &[]));
    s.run(u64::from(RATE) * 6);
    assert_eq!(state(&s, 2), CueState::Idle);
    play(&mut s, &midi, &msc(5, 0x01, &[&[0x01]]));
    let warnings = |s: &OfflineShow| {
        log(s)
            .iter()
            .filter(|e| {
                e.level == LogLevel::Warn
                    && e.kind == LogKind::MidiIn
                    && e.message.contains("malformed MSC")
            })
            .count()
    };
    assert_eq!(warnings(&s), 1);
    // A command MSC does not define, and a message cut short after the device ID: each a
    // warning row naming its bytes.
    play(&mut s, &midi, &[0xF0, 0x7F, 0x05, 0x02, 0x01, 0x63, 0xF7]);
    assert_eq!(warnings(&s), 2);
    play(&mut s, &midi, &[0xF0, 0x7F, 0x05]);
    assert_eq!(warnings(&s), 3);
    assert!(log(&s).iter().any(|e| e.message.ends_with("F0 7F 05")));
    // SET (defined, not answered) gives none.
    play(&mut s, &midi, &msc(5, 0x06, &[&[0x01, 0x00, 0x7F, 0x00]]));
    assert_eq!(warnings(&s), 3);
}

/// A cart first in the list order is not the list a MIDI GO, playhead next or MSC GO falls back
/// to once the list they acted on is deleted: a cart has no playhead, so they act on the main
/// list.
#[test]
fn midi_go_and_msc_go_with_a_cart_first_fire_the_main_list() {
    let midi = devices();
    let second = CueListId(Uuid::from_u128(901));
    let mut s = midi_show(vec![wait(1), wait(2), wait(3)], &midi, |ws| {
        let mut tile = memo(30);
        tile.cart_position = Some(openlab_core::CartPosition { row: 1, column: 1 });
        ws.cue_lists.insert(
            0,
            CueList {
                id: CueListId(Uuid::from_u128(950)),
                name: "Cue Cart".into(),
                number: None,
                cues: vec![tile],
                timecode: Default::default(),
                cart: Some(openlab_core::CartGrid::default()),
                settings: Default::default(),
            },
        );
        ws.cue_lists.push(CueList {
            id: second,
            name: "Second".into(),
            number: None,
            cues: vec![wait(20)],
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        });
        ws.settings.midi_controls.msc = true;
        ws.settings.midi_controls.musical = true;
        ws.settings.midi_controls.controls = vec![
            control(OscControlAction::Go, MidiCommand::NoteOn, 60),
            control(OscControlAction::PlayheadNext, MidiCommand::NoteOn, 61),
        ];
    });
    // The operator works in the second list, then deletes it.
    s.transport(TransportAction::SetPlayhead {
        list: second,
        cue: Some(id(20)),
    });
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::RemoveCueList { id: second }),
        coalesce: None,
    });
    assert!(
        s.control()
            .workspace()
            .cue_lists
            .iter()
            .all(|l| l.id != second)
    );
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(state(&s, 1), CueState::Running, "MIDI GO with a cart first");
    play(&mut s, &midi, &[0x90, 61, 100]);
    assert_eq!(
        playhead(&s),
        Some(id(3)),
        "MIDI playhead next with a cart first"
    );
    play(&mut s, &midi, &msc(0, 0x01, &[]));
    assert_eq!(state(&s, 3), CueState::Running, "MSC GO with a cart first");
}

/// QLab 5 manual p. 103: SEQUENCE+ and - move the playhead one cue sequence (a cue and the cues
/// its auto-continue or auto-follow chain starts), not one cue.
#[test]
fn msc_sequence_moves_the_playhead_one_cue_sequence() {
    let midi = devices();
    let mut first = wait(1);
    first.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let mut s = midi_show(vec![first, wait(2), wait(3), wait(4)], &midi, |ws| {
        ws.settings.midi_controls.msc = true;
    });
    assert_eq!(playhead(&s), Some(id(1)));
    play(&mut s, &midi, &msc(0, 0x13, &[]));
    assert_eq!(playhead(&s), Some(id(3)));
    play(&mut s, &midi, &msc(0, 0x13, &[]));
    assert_eq!(playhead(&s), Some(id(4)));
    play(&mut s, &midi, &msc(0, 0x14, &[]));
    assert_eq!(playhead(&s), Some(id(3)));
    play(&mut s, &midi, &msc(0, 0x14, &[]));
    assert_eq!(playhead(&s), Some(id(1)));
    // At the first sequence it stays; nothing was started.
    play(&mut s, &midi, &msc(0, 0x14, &[]));
    assert_eq!(playhead(&s), Some(id(1)));
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// The workspace controls' Playhead Next Sequence and Playhead Previous Sequence rows move the
/// playhead as MSC SEQUENCE+ and - do.
#[test]
fn workspace_sequence_controls_move_the_playhead_one_cue_sequence() {
    let midi = devices();
    let mut first = wait(1);
    first.continue_mode = openlab_core::ContinueMode::AutoContinue;
    let mut s = midi_show(vec![first, wait(2), wait(3)], &midi, |ws| {
        let c = &mut ws.settings.midi_controls;
        c.musical = true;
        c.controls = vec![
            control(
                OscControlAction::PlayheadNextSequence,
                MidiCommand::NoteOn,
                10,
            ),
            control(
                OscControlAction::PlayheadPreviousSequence,
                MidiCommand::NoteOn,
                11,
            ),
        ];
    });
    play(&mut s, &midi, &[0x90, 10, 64]);
    assert_eq!(playhead(&s), Some(id(3)));
    play(&mut s, &midi, &[0x90, 11, 64]);
    assert_eq!(playhead(&s), Some(id(1)));
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// A console sending MSC SET (its faders) to this device or to all, or malformed MSC to another
/// device, is not openLab's business: no rows. Malformed MSC to this device warns, limited per
/// device as its `midi_in` rows are.
#[test]
fn a_flood_of_msc_set_or_malformed_msc_gives_a_handful_of_log_rows() {
    let midi = devices();
    let mut s = midi_show(vec![wait(1)], &midi, |ws| {
        ws.settings.midi_controls.msc = true;
        ws.settings.midi_controls.msc_device_id = 5;
    });
    let rows = |s: &OfflineShow| log(s).iter().filter(|e| e.kind == LogKind::MidiIn).count();
    for k in 0..1000 {
        let device = if k % 2 == 0 { 5 } else { 127 };
        play(
            &mut s,
            &midi,
            &msc(device, 0x06, &[&[0x01, 0x00, 0x7F, 0x00]]),
        );
    }
    for _ in 0..1000 {
        play(&mut s, &midi, &msc(6, 0x01, &[&[0x01]]));
    }
    assert_eq!(rows(&s), 0);
    for _ in 0..1000 {
        play(&mut s, &midi, &msc(5, 0x01, &[&[0x01]]));
    }
    let warned = rows(&s);
    assert!((1..=51).contains(&warned), "{warned} rows");
    assert_eq!(state(&s, 1), CueState::Idle);
}

#[test]
fn msc_with_a_cue_list_finds_the_cue_there_and_an_unknown_number_warns() {
    let midi = devices();
    let mut a = wait(1);
    a.number = Some("5".into());
    let mut b = wait(2);
    b.number = Some("6".into());
    let mut s = midi_show(vec![a], &midi, |ws| {
        ws.settings.midi_controls.msc = true;
        ws.cue_lists.push(CueList {
            id: CueListId(Uuid::from_u128(0x77)),
            name: "Second".into(),
            number: Some("2".into()),
            cues: vec![b],
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        });
    });
    // Cue "5" is in the first list only: not found in list "2".
    play(&mut s, &midi, &msc(0, 0x01, &[b"5", b"2"]));
    assert_eq!(state(&s, 1), CueState::Idle);
    assert!(
        log(&s)
            .iter()
            .any(|e| e.level == LogLevel::Warn && e.message.contains("no cue is numbered \"5\""))
    );
    play(&mut s, &midi, &msc(0, 0x01, &[b"6", b"2"]));
    assert_eq!(
        (state(&s, 1), state(&s, 2)),
        (CueState::Idle, CueState::Running)
    );
    play(&mut s, &midi, &msc(0, 0x01, &[b"9"]));
    assert!(
        log(&s)
            .iter()
            .any(|e| e.level == LogLevel::Warn && e.message.contains("no cue is numbered \"9\""))
    );
}

#[test]
fn a_controller_fade_reaches_the_device_rising_and_ends_on_its_value() {
    let midi = devices();
    let fader = MidiCue {
        command: MidiCommand::ControlChange,
        byte1: 7,
        byte2: 0,
        fade: true,
        duration: 2.0,
        fade_to: 100,
        ..MidiCue::default()
    };
    let mut s = midi_show(vec![midi_cue(1, fader)], &midi, |_| {});
    go(&mut s);
    s.run(u64::from(RATE) * 3);
    let values: Vec<u8> = sent(&mut s, &midi).iter().map(|(_, b)| b[2]).collect();
    assert_eq!(values.first(), Some(&0));
    assert_eq!(values.last(), Some(&100));
    assert!(values.windows(2).all(|w| w[0] < w[1]), "{values:?}");
    assert!(values.len() > 40, "{}", values.len());
}

#[test]
fn msc_and_sysex_cues_reach_the_device_framed_and_a_bad_sysex_is_broken() {
    let midi = devices();
    let msc_cue = MidiCue {
        message_type: MidiMessageType::Msc,
        msc_command: MscCommand::Go,
        msc_device_id: 3,
        q_number: "12".into(),
        q_list: "2".into(),
        ..MidiCue::default()
    };
    let sysex = |text: &str| MidiCue {
        message_type: MidiMessageType::Sysex,
        sysex: text.into(),
        ..MidiCue::default()
    };
    let mut s = midi_show(
        vec![
            midi_cue(1, msc_cue),
            midi_cue(2, sysex("43 10 3E 0D")),
            midi_cue(3, sysex("4G")),
        ],
        &midi,
        |_| {},
    );
    go(&mut s);
    go(&mut s);
    s.run(BLOCK);
    let bytes: Vec<Vec<u8>> = sent(&mut s, &midi).into_iter().map(|(_, b)| b).collect();
    assert_eq!(
        bytes,
        [
            vec![
                0xF0, 0x7F, 3, 0x02, 0x01, 0x01, b'1', b'2', 0x00, b'2', 0xF7
            ],
            vec![0xF0, 0x43, 0x10, 0x3E, 0x0D, 0xF7],
        ]
    );
    assert_eq!(state(&s, 3), CueState::Broken);
}

#[test]
fn the_midi_overrides_hold_back_each_kind_and_the_file_is_unchanged() {
    let midi = devices();
    let sysex = MidiCue {
        message_type: MidiMessageType::Sysex,
        sysex: "01".into(),
        ..MidiCue::default()
    };
    let mut s = midi_show(
        vec![
            midi_cue(1, note_on()),
            midi_cue(2, sysex),
            triggered(wait(3), 1),
        ],
        &midi,
        |_| {},
    );
    let revision = s.control().revision();
    overrides(
        &mut s,
        MidiOverrides {
            voice_output_disabled: true,
            voice_input_disabled: true,
            ..MidiOverrides::default()
        },
    );
    assert!(s.control().midi_overrides().voice_output_disabled);
    go(&mut s);
    go(&mut s);
    s.run(BLOCK);
    // Voice held back, SysEx sent: each kind on its own.
    assert_eq!(
        sent(&mut s, &midi),
        [("Desk".to_owned(), vec![0xF0, 0x01, 0xF7])]
    );
    assert_eq!(state(&s, 1), CueState::Idle, "the cue still ran");
    play(&mut s, &midi, &[0x90, 1, 127]);
    assert_eq!(state(&s, 3), CueState::Idle, "voice input is off");
    assert_eq!(s.control().revision(), revision, "not an edit");
    overrides(&mut s, MidiOverrides::default());
    play(&mut s, &midi, &[0x90, 1, 127]);
    assert_eq!(state(&s, 3), CueState::Running);
}

#[test]
fn midi_log_rows_come_only_while_the_workspace_logs_midi() {
    let midi = devices();
    let mut s = midi_show(vec![midi_cue(1, note_on())], &midi, |_| {});
    play(&mut s, &midi, &[0x90, 5, 5]);
    go(&mut s);
    s.run(BLOCK);
    sent(&mut s, &midi);
    assert!(
        !log(&s)
            .iter()
            .any(|e| matches!(e.kind, LogKind::MidiIn | LogKind::MidiOut))
    );
    let mut s = midi_show(vec![midi_cue(1, note_on())], &midi, |ws| {
        ws.settings.log_midi_in = true;
        ws.settings.log_midi_out = true;
    });
    play(&mut s, &midi, &[0x90, 5, 5]);
    go(&mut s);
    s.run(BLOCK);
    sent(&mut s, &midi);
    let rows: Vec<(LogKind, String, Option<String>)> = log(&s)
        .into_iter()
        .filter(|e| matches!(e.kind, LogKind::MidiIn | LogKind::MidiOut))
        .map(|e| (e.kind, e.message, e.source))
        .collect();
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0].0, LogKind::MidiIn);
    assert_eq!(rows[0].2.as_deref(), Some("midi Keys"));
    assert_eq!(rows[1].0, LogKind::MidiOut);
    assert!(rows[1].1.ends_with("to Desk"), "{}", rows[1].1);
}

#[test]
fn a_flood_of_midi_input_is_cut_off_counted_and_the_show_goes_on() {
    let midi = devices();
    let mut s = midi_show(vec![memo(1), triggered(memo(2), 1)], &midi, |_| {});
    // Far more packets than may wait, none handled meanwhile.
    for _ in 0..(MAX_MIDI_WAITING * 3) {
        midi.receive("Keys", &[0x90, 9, 9]);
    }
    s.tick();
    assert!(
        log(&s)
            .iter()
            .any(|e| e.level == LogLevel::Warn && e.message.contains("MIDI message(s) dropped"))
    );
    // One turn takes a bounded share, so the tick that runs the show comes between turns; the
    // backlog is worked off over the next ticks and the trigger behind it still fires.
    for _ in 0..MAX_MIDI_WAITING {
        midi.receive("Keys", &[0x90, 9, 9]);
    }
    // Takes in what has arrived.
    s.transport(TransportAction::ResumeAll);
    assert!(
        s.control().midi_input_waiting(),
        "one turn takes a bounded share"
    );
    play(&mut s, &midi, &[0x90, 1, 127]);
    let started = |s: &OfflineShow| {
        log(s)
            .iter()
            .any(|e| e.kind == LogKind::CueStart && e.cue == Some(id(2)))
    };
    for _ in 0..MAX_MIDI_WAITING / MIDI_EVENTS_PER_TURN {
        s.tick();
    }
    assert!(started(&s));
    assert!(!s.control().midi_input_waiting());
}

/// A panic, a Stop All, a Pause All or a Stop of its cue from the app voids the MIDI that waited for
/// its turn: a trigger behind a flood does not start its cue after it, what only moves the playhead
/// still does, and one played after it starts its cue.
#[test]
fn a_stop_or_pause_voids_the_midi_waiting_for_its_turn() {
    let stop = TransportAction::Stop {
        cue: id(3),
        fade_out: None,
    };
    for press in [
        None,
        Some(TransportAction::StopAll),
        Some(TransportAction::PauseAll),
        Some(stop),
    ] {
        let midi = devices();
        let next = OscControlAction::PlayheadNext;
        let cues = vec![memo(1), memo(2), triggered(wait(3), 1)];
        let mut s = midi_show(cues, &midi, |ws| {
            ws.settings.midi_controls.musical = true;
            ws.settings.midi_controls.controls = vec![control(next, MidiCommand::NoteOn, 2)];
        });
        for _ in 0..MIDI_EVENTS_PER_TURN * 3 {
            midi.receive("Keys", &[0x90, 9, 9]);
        }
        midi.receive("Keys", &[0x90, 1, 127]);
        midi.receive("Keys", &[0x90, 2, 127]);
        match press.clone() {
            None => s.panic_all(),
            Some(action) => drop(s.transport(action)),
        }
        assert!(s.control().midi_input_waiting());
        while s.control().midi_input_waiting() {
            s.tick();
        }
        assert_eq!(state(&s, 3), CueState::Idle, "{press:?}");
        assert_eq!(playhead(&s), Some(id(2)), "{press:?}");
        play(&mut s, &midi, &[0x90, 1, 127]);
        assert_eq!(state(&s, 3), CueState::Running, "{press:?}");
    }
}

/// A MIDI GO that waited while the app stopped its cue: the GO is made, so the playhead moves on, and
/// nothing of the stopped cue sounds; the release of a key that waited while the app paused
/// everything still stops its cue.
#[test]
fn a_waiting_go_of_a_stopped_cue_is_silent_and_a_waiting_release_still_stops() {
    let midi = devices();
    let mut held = triggered(wait(3), 1);
    held.second_trigger = openlab_core::SecondTrigger::Stop;
    held.second_trigger_on_release = true;
    let cues = vec![audio(1, &wav(&dc(48_000, 0.5)), 0), memo(2), held];
    let mut s = midi_show(cues, &midi, |ws| {
        ws.settings.midi_controls.musical = true;
        let go = control(OscControlAction::Go, MidiCommand::NoteOn, 2);
        ws.settings.midi_controls.controls = vec![go];
    });
    let stop = TransportAction::HardStop { cue: id(1) };
    play_late(&mut s, &midi, &[0x90, 2, 127], |s| {
        s.transport(stop);
    });
    assert_eq!(playhead(&s), Some(id(2)));
    s.run(4800);
    assert_eq!(first_nonzero(&s.channel(0)), None);
    assert_eq!(state(&s, 1), CueState::Idle);

    play(&mut s, &midi, &[0x90, 1, 127]);
    assert_eq!(state(&s, 3), CueState::Running);
    play_late(&mut s, &midi, &[0x80, 1, 0], |s| {
        s.transport(TransportAction::PauseAll);
    });
    assert_eq!(state(&s, 3), CueState::Idle);
}

/// Plays `bytes` behind more MIDI than the loop acts on at once, does `meanwhile` while they wait, and
/// lets them have their turn.
fn play_late(
    s: &mut OfflineShow,
    midi: &VirtualMidi,
    bytes: &[u8],
    meanwhile: impl FnOnce(&mut OfflineShow),
) {
    for _ in 0..MIDI_EVENTS_PER_TURN * 2 {
        midi.receive("Keys", &[0x90, 9, 9]);
    }
    midi.receive("Keys", bytes);
    meanwhile(s);
    assert!(s.control().midi_input_waiting());
    while s.control().midi_input_waiting() {
        s.tick();
    }
}

/// A GO waits while the app stops its cue and starts it again: the later start plays on untouched,
/// whatever a second trigger does to the cue, and the playhead moves on.
#[test]
fn a_waiting_go_leaves_a_later_start_of_its_stopped_cue_alone() {
    use openlab_core::SecondTrigger;
    for option in [
        SecondTrigger::HardStopAndRestart,
        SecondTrigger::Stop,
        SecondTrigger::Nothing,
    ] {
        let midi = devices();
        let ramp: Vec<f32> = (0..16_000).map(|n| n as f32 / 16_000.0).collect();
        let mut first = audio(1, &wav(&ramp), 0);
        first.second_trigger = option;
        let mut s = midi_show(vec![first, memo(2)], &midi, |ws| {
            ws.settings.midi_controls.musical = true;
            let go = control(OscControlAction::Go, MidiCommand::NoteOn, 2);
            ws.settings.midi_controls.controls = vec![go];
        });
        let mut from = 0;
        play_late(&mut s, &midi, &[0x90, 2, 127], |s| {
            s.transport(TransportAction::HardStop { cue: id(1) });
            from = start(s, 1) as usize;
            s.step();
        });
        s.run(4000);
        assert_eq!(state(&s, 1), CueState::Running, "{option:?}");
        assert_eq!(playhead(&s), Some(id(2)), "{option:?}");
        let sound = s.channel(0);
        let plays = &sound[from + 10..from + 3000];
        assert!(plays.windows(2).all(|w| w[1] > w[0]), "{option:?}: cut");
    }
}

/// A panic that waited behind a Stop All is carried out: the echoes that Stop All leaves are gone
/// after it.
#[test]
fn a_waiting_panic_silences_the_echoes_of_a_stop_all() {
    let echoes = with_effects(audio(1, &wav(&dc(20_000, 0.25)), 0), &[echo(1, 1600, 50.0)]);
    let midi = devices();
    let mut s = midi_show(vec![echoes], &midi, |ws| {
        ws.settings.panic_duration = 0.1;
        ws.settings.midi_controls.musical = true;
        let panic = control(OscControlAction::PanicAll, MidiCommand::NoteOn, 2);
        ws.settings.midi_controls.controls = vec![panic];
    });
    start(&mut s, 1);
    s.run(8400);
    play_late(&mut s, &midi, &[0x90, 2, 127], |s| {
        s.transport(TransportAction::StopAll);
    });
    let at = s.now() as usize;
    s.run(4000);
    assert_level(&s.channel(0)[at + 900..], 0.0, 1e-6, "the panic's fade");
}

/// The release that stops a cue waits while the app pauses the cue: it stops it.
#[test]
fn a_waiting_release_stops_a_cue_paused_after_it() {
    let midi = devices();
    let mut held = triggered(wait(1), 1);
    held.second_trigger = openlab_core::SecondTrigger::Stop;
    held.second_trigger_on_release = true;
    let mut s = midi_show(vec![held], &midi, |_| {});
    play(&mut s, &midi, &[0x90, 1, 127]);
    play_late(&mut s, &midi, &[0x80, 1, 0], |s| {
        s.transport(TransportAction::Pause { cue: id(1) });
        assert_eq!(state(s, 1), CueState::Paused);
    });
    assert_eq!(state(&s, 1), CueState::Idle);
}

/// The name of the CoreMIDI source the child process below makes, set by the test that starts it.
#[cfg(target_os = "macos")]
const MIDI_SOURCE: &str = "OPENLAB_MIDI_TEST_SOURCE";

/// Not a test on its own: does nothing unless a parent test started it with [`MIDI_SOURCE`] set.
/// A CoreMIDI source in another process, as a plugged-in device is: one the engine's own process
/// makes reaches its device list without the run loop the engine needs for real devices. Reads
/// `make`, `drop` and `note` lines (a note on 1 at 127) and answers each on stdout.
#[cfg(target_os = "macos")]
#[test]
fn the_child_that_is_a_midi_source() {
    use coremidi::{Client, PacketBuffer};
    use std::io::BufRead;

    let Ok(name) = std::env::var(MIDI_SOURCE) else {
        return;
    };
    let client = match Client::new("openLab test source") {
        Ok(client) => client,
        Err(status) => {
            println!("refused {status}");
            return;
        }
    };
    let mut source = None;
    for line in std::io::stdin().lock().lines() {
        match line.unwrap().as_str() {
            "make" => match client.virtual_source(&name) {
                Ok(made) => {
                    source = Some(made);
                    println!("done make");
                }
                Err(status) => println!("refused {status}"),
            },
            "drop" => {
                source = None;
                println!("done drop");
            }
            "note" => {
                let sent = source
                    .as_ref()
                    .map(|s| s.received(&PacketBuffer::new(0, &[0x90, 1, 127])));
                println!("done note {sent:?}");
            }
            _ => return,
        }
    }
}

/// The child process above, run by a test: [`Self::ask`] sends it a command and returns its
/// answer.
#[cfg(target_os = "macos")]
struct SourceProcess {
    child: std::process::Child,
    to: Option<std::process::ChildStdin>,
    from: std::io::Lines<std::io::BufReader<std::process::ChildStdout>>,
}

#[cfg(target_os = "macos")]
impl SourceProcess {
    fn start(name: &str) -> Self {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "midi::the_child_that_is_a_midi_source",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(MIDI_SOURCE, name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let to = child.stdin.take();
        let from = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        Self { child, to, from }
    }

    /// The harness's own lines are passed over (its first shares a line with an answer).
    fn ask(&mut self, command: &str) -> String {
        use std::io::Write;
        writeln!(self.to.as_mut().unwrap(), "{command}").unwrap();
        self.from
            .by_ref()
            .map(Result::unwrap)
            .find_map(|l| {
                let at = l.find("done ").or_else(|| l.find("refused "))?;
                Some(l[at..].to_owned())
            })
            .unwrap_or_else(|| panic!("the source process ended at {command}"))
    }

    /// Its stdin closed, the child ends; its last lines are read so it can write them.
    fn end(mut self) {
        self.to = None;
        self.from.by_ref().for_each(drop);
        let _ = self.child.wait();
    }
}

/// H1: on the machine's own MIDI (CoreMIDI), a source that appears after the engine started is
/// listed, leaves when it goes, and when it comes back its note fires the cue's trigger. The
/// source is a virtual one in a child process; a machine whose CoreMIDI refuses one says skipped.
#[cfg(target_os = "macos")]
#[test]
fn a_system_midi_source_plugged_in_after_start_is_listed_and_one_that_returns_fires_its_trigger() {
    let ws = workspace(vec![memo(1), triggered(wait(2), 1)]);
    let mut c = config(&ws);
    c.midi = MidiConfig::System;
    let mut s = show_with(ws, c);
    s.set_settle_timeout(std::time::Duration::from_secs(10));
    if !s.wait_for(|c| c.midi_listed().is_some()) {
        let off = log(&s).iter().any(|e| e.message.contains("MIDI is off"));
        assert!(off, "the MIDI thread neither listed devices nor said why");
        eprintln!("skipped: the machine's MIDI did not start here");
        return;
    }
    let listed = |c: &openlab_engine::control::Control, name: &str| {
        c.midi_listed()
            .is_some_and(|(i, _)| i.iter().any(|n| n == name))
    };

    let name = format!("openLab test source {}", std::process::id());
    let mut source = SourceProcess::start(&name);
    let made = source.ask("make");
    if made.starts_with("refused") {
        source.end();
        eprintln!("skipped: CoreMIDI makes no virtual source here ({made})");
        return;
    }
    assert!(s.wait_for(|c| listed(c, &name)), "a new source is listed");
    assert_eq!(source.ask("drop"), "done drop");
    assert!(
        s.wait_for(|c| !listed(c, &name)),
        "a source that went is not"
    );
    assert_eq!(source.ask("make"), "done make");
    assert!(
        s.wait_for(|c| listed(c, &name)),
        "a source that came back is"
    );
    assert_eq!(source.ask("note"), "done note Some(Ok(()))");
    assert!(s.wait_for(|c| c.engine().state(id(2)) == CueState::Running));
    assert_eq!(playhead(&s), Some(id(1)));
    source.end();
}

/// A list's MIDI trigger starts it, its release stops it when the second trigger is on release,
/// and a MIDI GO after it still acts on the main list; so does one after another list is put
/// first, before any playhead has moved.
#[test]
fn a_lists_note_starts_it_and_midi_go_stays_on_the_main_list() {
    let midi = devices();
    let second = CueListId(Uuid::from_u128(901));
    let mut s = midi_show(vec![wait(1), wait(2)], &midi, |ws| {
        let mut list = CueList {
            id: second,
            name: "Second".into(),
            number: None,
            cues: vec![wait(20), wait(21)],
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        };
        let mut keyed = wait(99);
        keyed.triggers.midi.enabled = true;
        keyed.triggers.midi.command = MidiCommand::NoteOn;
        keyed.triggers.midi.byte1 = ByteMatch::Is(72);
        list.settings.triggers = keyed.triggers;
        list.settings.second_trigger = openlab_core::SecondTrigger::HardStop;
        list.settings.second_trigger_on_release = true;
        ws.cue_lists.push(list);
        ws.settings.midi_controls.musical = true;
        ws.settings.midi_controls.controls =
            vec![control(OscControlAction::Go, MidiCommand::NoteOn, 60)];
    });
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::MoveCueList {
            id: second,
            index: 0,
        }),
        coalesce: None,
    });
    play(&mut s, &midi, &[0x90, 72, 100]);
    assert_eq!(state(&s, 20), CueState::Running);
    play(&mut s, &midi, &[0x80, 72, 0]);
    assert_eq!(state(&s, 20), CueState::Idle);
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(state(&s, 21), CueState::Idle);
}

/// A show opened with several lists, and a list added to it, leave a MIDI GO on the main list:
/// the first word of where a list's playhead stands is not a move of it.
#[test]
fn midi_go_fires_the_main_list_after_opening_a_show_with_two_and_adding_a_third() {
    let midi = devices();
    let mut s = midi_show(vec![wait(1), wait(2)], &midi, |ws| {
        ws.cue_lists.push(CueList {
            id: CueListId(Uuid::from_u128(901)),
            name: "Second".into(),
            number: None,
            cues: vec![wait(20)],
            timecode: Default::default(),
            cart: None,
            settings: Default::default(),
        });
        ws.settings.midi_controls.musical = true;
        ws.settings.midi_controls.controls =
            vec![control(OscControlAction::Go, MidiCommand::NoteOn, 60)];
    });
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(
        (state(&s, 1), state(&s, 20)),
        (CueState::Running, CueState::Idle)
    );
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::AddCueList {
            index: 0,
            id: CueListId(Uuid::from_u128(902)),
            name: "New".into(),
        }),
        coalesce: None,
    });
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(state(&s, 2), CueState::Running);
}

/// A show of a main list and a second list of 20, 21 whose own trigger is note 72; note 60 is GO.
fn noted_list_show(midi: &VirtualMidi, go: u8) -> (OfflineShow, CueListId) {
    let second = CueListId(Uuid::from_u128(901));
    let s = midi_show(vec![wait(1), wait(2), wait(3)], midi, |ws| {
        let mut list = ws.cue_lists.first().unwrap().clone();
        list.id = second;
        list.cues = vec![wait(20), wait(21)];
        list.settings.triggers.midi.enabled = true;
        list.settings.triggers.midi.command = MidiCommand::NoteOn;
        list.settings.triggers.midi.byte1 = ByteMatch::Is(72);
        ws.cue_lists.push(list);
        ws.settings.midi_controls.musical = true;
        ws.settings.midi_controls.controls =
            vec![control(OscControlAction::Go, MidiCommand::NoteOn, go)];
    });
    (s, second)
}

/// Neither Reset All after a list was started by its trigger, nor a paste into an empty list, takes
/// GO from the list the operator is on.
#[test]
fn a_reset_or_a_paste_leaves_midi_go_on_the_operators_list() {
    let midi = devices();
    let (mut s, second) = noted_list_show(&midi, 60);
    play(&mut s, &midi, &[0x90, 72, 100]);
    s.transport(TransportAction::ResetAll);
    assert_eq!(state(&s, 20), CueState::Idle);
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(state(&s, 1), CueState::Running);
    assert_eq!(state(&s, 20), CueState::Idle);
    for n in [20, 21] {
        let rid = s.request_id();
        s.send(ClientMessage::Command {
            id: rid,
            command: Box::new(openlab_core::Command::RemoveCue { id: id(n) }),
            coalesce: None,
        });
    }
    let rid = s.request_id();
    s.send(ClientMessage::Command {
        id: rid,
        command: Box::new(openlab_core::Command::Paste {
            at: openlab_core::Position {
                list: second,
                parent: None,
                index: 0,
            },
            cues: vec![wait(30)],
        }),
        coalesce: None,
    });
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(state(&s, 2), CueState::Running);
    assert_eq!(state(&s, 30), CueState::Idle);
}

/// One note that is the workspace's GO and the active list's own trigger makes one GO, and says
/// that the two clash.
#[test]
fn a_note_shared_by_midi_go_and_the_active_list_makes_one_go_and_warns() {
    let midi = devices();
    let (mut s, second) = noted_list_show(&midi, 72);
    s.transport(TransportAction::SetPlayhead {
        list: second,
        cue: Some(id(21)),
    });
    s.transport(TransportAction::SetPlayhead {
        list: second,
        cue: Some(id(20)),
    });
    s.take_outbound();
    play(&mut s, &midi, &[0x90, 72, 100]);
    assert_eq!(state(&s, 20), CueState::Running);
    assert_eq!(state(&s, 21), CueState::Idle);
    let told = changes(&s.take_outbound()).into_iter().any(|c| {
        serde_json::to_string(&c)
            .unwrap()
            .contains("list_trigger_clash")
    });
    assert!(told);
}

/// A list started by its trigger that sends its own playhead back with a GoTo cue does not take GO;
/// a GoTo cue of the list the operator is on takes GO to its target's list.
#[test]
fn a_goto_moves_midi_go_only_from_the_operators_list() {
    let midi = devices();
    let goto = |n, target| {
        let target = Some(id(target));
        openlab_core::Cue {
            kind: openlab_core::CueKind::GoTo { target },
            ..wait(n)
        }
    };
    let (mut s, second) = noted_list_show(&midi, 60);
    for (list, index, cue) in [(second, 0, goto(22, 21)), (list_id(), 1, goto(9, 20))] {
        let rid = s.request_id();
        s.send(ClientMessage::Command {
            id: rid,
            command: Box::new(openlab_core::Command::AddCue {
                at: openlab_core::Position {
                    list,
                    parent: None,
                    index,
                },
                cue,
                auto_number: false,
            }),
            coalesce: None,
        });
    }
    // The second list stands on its GoTo without the operator having been there.
    s.transport(TransportAction::ResetAll);
    play(&mut s, &midi, &[0x90, 72, 100]);
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(
        state(&s, 1),
        CueState::Running,
        "GO stayed on the main list"
    );
    play(&mut s, &midi, &[0x90, 60, 100]);
    play(&mut s, &midi, &[0x90, 60, 100]);
    assert_eq!(state(&s, 20), CueState::Running, "its GoTo took GO along");
}
