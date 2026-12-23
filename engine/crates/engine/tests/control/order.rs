// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Messages that arrive together leave the show as the same messages do one at a time, each with its
//! ticks before the next, at the same time: through the device loop, from the app, OSC and MIDI, with
//! edits and undo among them.

use std::time::Duration;

use crate::show::*;
use openlab_core::protocol::{ClientMessage, RequestId, ServerMessage, TransportAction};
use openlab_core::{
    ByteMatch, Command, ContinueMode, Cue, CueId, CueKind, CueState, FadeCueCurve, FadeCurve,
    FadeLevels, GroupMode, MidiCommand, MidiControl, MidiTrigger, OscControlAction, SecondTrigger,
    TriggerChannel, Workspace,
};
use openlab_engine::control::midi::{MidiConfig, VirtualMidi};
use openlab_engine::control::{
    Backend, Control, Inbox, OUTBOUND_CAPACITY, outbound_channel, reply_channel, runner,
};
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Msg {
    /// From the app or an OSC listener, which take the same way in.
    Do(TransportAction),
    /// A note at full velocity: the start of a cue, or one of the workspace's controls.
    Note(u8),
    NoteOff(u8),
    Delete(u128),
    Undo,
    Redo,
}
use Msg::{Delete, Do, Note, NoteOff, Redo, Undo};

const GO: u8 = 100;
const PANIC: u8 = 101;
const NEXT: u8 = 102;
/// 1 is a sound that continues to 2; 3 a five second Fade that stops 1; 4 and 5 last; 6 is a Stop
/// cue aimed at 4; 10 is a group of 11 and 12.
const CUES: [u128; 9] = [1, 2, 3, 4, 5, 6, 10, 11, 12];

fn start(n: u128) -> Msg {
    Do(TransportAction::Start {
        cue: id(n),
        audition: false,
    })
}

fn stop(n: u128) -> Msg {
    Do(TransportAction::Stop {
        cue: id(n),
        fade_out: None,
    })
}

fn pause(n: u128) -> Msg {
    Do(TransportAction::Pause { cue: id(n) })
}

fn resume(n: u128) -> Msg {
    Do(TransportAction::Resume { cue: id(n) })
}

fn go() -> Msg {
    Do(TransportAction::Go {
        list: list_id(),
        audition: false,
    })
}

fn next() -> Msg {
    Do(TransportAction::PlayheadNext { list: list_id() })
}

fn the_show(file: &std::path::Path) -> Workspace {
    let lasting = |n| cue(n, CueKind::Wait { duration: 9000.0 });
    let noted = |mut c: Cue, note: u8| {
        c.triggers.midi = MidiTrigger {
            enabled: true,
            command: MidiCommand::NoteOn,
            channel: TriggerChannel::Any,
            byte1: ByteMatch::Is(note),
            byte2: ByteMatch::Is(127),
        };
        c
    };
    let mut sound = noted(audio(1, file, 0), 1);
    sound.continue_mode = ContinueMode::AutoContinue;
    let fade = CueKind::Fade {
        target: Some(id(1)),
        duration: 5.0,
        curve: FadeCueCurve::like(FadeCurve::Linear),
        levels: FadeLevels {
            gangs: Box::default(),
            input_db: Box::default(),
            master_db: Some(-60.0),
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
        picture_effects: Default::default(),
    };
    let mut held = noted(lasting(5), 5);
    held.second_trigger = SecondTrigger::Stop;
    held.second_trigger_on_release = true;
    let mode = GroupMode::Timeline;
    let children = vec![lasting(11), lasting(12)];
    let mut group = noted(cue(10, CueKind::Group { mode, children }), 10);
    group.second_trigger = SecondTrigger::HardStopAndRestart;
    let mut ws = workspace(vec![
        sound,
        lasting(2),
        cue(3, fade),
        noted(lasting(4), 4),
        held,
        cue(
            6,
            CueKind::Stop {
                target: Some(id(4)),
            },
        ),
        group,
    ]);
    ws.settings.midi_controls.musical = true;
    ws.settings.midi_controls.controls = [
        (OscControlAction::Go, GO),
        (OscControlAction::PanicAll, PANIC),
        (OscControlAction::PlayheadNext, NEXT),
    ]
    .map(|(action, note)| MidiControl {
        action,
        command: MidiCommand::NoteOn,
        byte1: ByteMatch::Is(note),
        byte2: ByteMatch::Any,
    })
    .to_vec();
    ws
}

/// What is left of the show: the cues there are with their states, and the playhead.
type Left = (Vec<(CueId, CueState)>, Option<CueId>);

/// The show after `script`, sent `together` or each message once those before it have had two ticks.
/// The mixer stands still, so time does.
fn after(script: &[Msg], together: bool) -> Left {
    let file = wav(&dc(48_000, 0.5));
    let ws = the_show(&file);
    let midi = VirtualMidi::with(&["Keys"], &[]);
    let mut config = config(&ws);
    config.midi = MidiConfig::Virtual(midi.clone());
    let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
    let offline = Backend::Offline;
    let control = Control::new(ws, ctl, offline, config, inbox_tx.clone(), out_tx).unwrap();
    let doc = control.doc_ids()[0];
    let (reply, mut replies) = reply_channel();
    let send = |from: &Msg| {
        let id = RequestId(1);
        let message = match from {
            Note(note) => return assert!(midi.receive("Keys", &[0x90, *note, 127])),
            NoteOff(note) => return assert!(midi.receive("Keys", &[0x80, *note, 0])),
            Do(action) => ClientMessage::Transport {
                id,
                action: action.clone(),
            },
            Delete(n) => ClientMessage::Command {
                id,
                command: Box::new(Command::RemoveCue { id: self::id(*n) }),
                coalesce: None,
            },
            Undo => ClientMessage::Undo { id },
            Redo => ClientMessage::Redo { id },
        };
        inbox_tx
            .send(Inbox::Conn {
                doc: Some(doc),
                message,
                reply: reply.clone(),
            })
            .unwrap();
    };
    let of_midi = |msg: &&Msg| matches!(msg, Note(_) | NoteOff(_));
    // Five messages a wake.
    let mut ms = 0;
    let clock = || {
        ms += 1;
        Duration::from_millis(ms)
    };
    let (mut sent, mut answered, mut quiet) = (None, 0, 0);
    let mut left = None;
    runner::run_clocked(control, &inbox, clock, |c, _| {
        while let Ok(m) = replies.try_recv() {
            answered += usize::from(matches!(m, ServerMessage::Result { .. }));
        }
        let ready = midi.input_open("Keys")
            && c.midi_listed().is_some()
            && c.probes_pending() == 0
            && c.preloads_pending() == 0;
        let Some(done) = sent else {
            sent = ready.then_some(0);
            return;
        };
        let due = script[..done].iter().filter(|m| !of_midi(m)).count();
        let idle = answered == due && !c.midi_input_waiting();
        quiet = if idle { quiet + 1 } else { 0 };
        if quiet < 2 || left.is_some() {
            return;
        }
        quiet = 0;
        if done == script.len() {
            let ws = c.workspace();
            let there = |n: &u128| ws.find_cue(id(*n)).is_some();
            let state = |n: u128| (id(n), c.engine().state(id(n)));
            let cues = CUES.into_iter().filter(there).map(state).collect();
            left = Some((cues, c.engine().playhead(list_id())));
            inbox_tx.send(Inbox::Shutdown).unwrap();
            return;
        }
        let end = if together { script.len() } else { done + 1 };
        script[done..end].iter().for_each(send);
        sent = Some(end);
    });
    left.unwrap()
}

#[track_caller]
fn assert_same(script: &[Msg]) -> Left {
    let left = after(script, true);
    assert_eq!(left, after(script, false), "{script:?}");
    left
}

/// A stop never makes what came before it not to have been: the cases a design that let stops go ahead
/// got wrong, each as one after another leaves them.
#[test]
fn what_comes_together_is_done_one_after_another() {
    let state = |left: &Left, n: u128| left.0.iter().find(|(cue, _)| *cue == id(n)).map(|c| c.1);
    let stop_all = || Do(TransportAction::StopAll);
    let reset = || Do(TransportAction::ResetAll);
    let (runs, idle) = (Some(CueState::Running), Some(CueState::Idle));

    let left = assert_same(&[start(4), pause(4)]);
    assert_eq!(state(&left, 4), Some(CueState::Paused));
    let left = assert_same(&[start(4), pause(4), resume(4)]);
    assert_eq!(state(&left, 4), runs);
    // The Fade finds its sound.
    let left = assert_same(&[start(1), start(3)]);
    assert_eq!(state(&left, 1), Some(CueState::Fading));
    let left = assert_same(&[go(), stop(1)]);
    assert_eq!((state(&left, 1), state(&left, 2)), (idle, runs));
    for (end, script) in [
        (3, vec![go(), Note(PANIC)]),
        (4, vec![go(), go(), stop_all()]),
        (3, vec![next(), Note(NEXT), reset(), go()]),
    ] {
        assert_eq!(assert_same(&script).1, Some(id(end)), "{script:?}");
    }
    // The GO fires the cue that is deleted after it, not the next.
    let left = assert_same(&[next(), next(), next(), go(), Delete(4)]);
    assert_eq!((state(&left, 4), state(&left, 5)), (None, idle));
    let left = assert_same(&[start(1), Delete(1), Undo]);
    assert_eq!(state(&left, 1), idle);
    let left = assert_same(&[Note(4), Note(PANIC), start(5)]);
    assert_eq!((state(&left, 4), state(&left, 5)), (idle, runs));
}

fn messages() -> impl Strategy<Value = Msg> {
    let cue = || prop::sample::select(&CUES[..]);
    prop_oneof![
        5 => cue().prop_map(start),
        3 => Just(go()),
        3 => cue().prop_map(stop),
        2 => cue().prop_map(pause),
        2 => cue().prop_map(resume),
        1 => Just(next()),
        2 => prop::sample::select(vec![
            TransportAction::Panic,
            TransportAction::StopAll,
            TransportAction::HardStopAll,
            TransportAction::ResetAll,
            TransportAction::PauseAll,
            TransportAction::ResumeAll,
        ]).prop_map(Do),
        5 => prop::sample::select(vec![1, 4, 5, 10, GO, PANIC, NEXT]).prop_map(Note),
        1 => Just(NoteOff(5)),
        2 => cue().prop_map(Delete),
        2 => Just(Undo),
        1 => Just(Redo),
    ]
}

/// `OPENLAB_PROP_CASES` for a long sweep.
fn cases() -> u32 {
    let set = std::env::var("OPENLAB_PROP_CASES").ok();
    set.and_then(|v| v.parse().ok()).unwrap_or(64)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn messages_together_leave_the_show_as_one_at_a_time(
        script in prop::collection::vec(messages(), 1..25)
    ) {
        prop_assert_eq!(after(&script, true), after(&script, false));
    }
}
