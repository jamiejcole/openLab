// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Messages that arrive together leave the show as the same messages do one at a time, each with its
//! ticks before the next, at the same time: through the device loop, from the app, OSC and MIDI, with
//! edits and undo among them. A stop of everything is besides heard as it arrives, which changes
//! nothing of what each tick finds.

use std::time::Duration;

use crate::show::*;
use openlab_core::protocol::{ClientMessage, RequestId, ServerMessage, TransportAction};
use openlab_core::{
    ByteMatch, Command, ContinueMode, Cue, CueId, CueKind, CueState, FadeCueCurve, FadeCurve,
    FadeLevels, GroupMode, MidiCommand, MidiControl, MidiTrigger, OscControlAction, SecondTrigger,
    TriggerChannel, Workspace, WorkspaceSetting,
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
    /// The workspace takes no MIDI controls any more.
    Unmap,
    Undo,
    Redo,
}
use Msg::{Delete, Do, Note, NoteOff, Redo, Undo, Unmap};

const GO: u8 = 100;
const PANIC: u8 = 101;
const NEXT: u8 = 102;
/// 1 is a sound that continues to 2; 3 a five second Fade that stops 1; 4 and 5 last; 6 is a Stop
/// cue aimed at 4; 10 is a group of 11 and 12; 20 is one of 21 and 22 that is entered, and goes on to
/// 30, 31 the last. The list's second trigger stops it.
const CUES: [u128; 14] = [1, 2, 3, 4, 5, 6, 10, 11, 12, 20, 21, 22, 30, 31];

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

fn start_list() -> Msg {
    Do(TransportAction::StartList { list: list_id() })
}

fn playhead(n: u128) -> Msg {
    Do(TransportAction::SetPlayhead {
        list: list_id(),
        cue: Some(id(n)),
    })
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
    let mode = GroupMode::StartFirstAndEnter;
    let children = vec![lasting(21), lasting(22)];
    let mut entered = cue(20, CueKind::Group { mode, children });
    entered.continue_mode = ContinueMode::AutoContinue;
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
        entered,
        lasting(30),
        lasting(31),
    ]);
    ws.cue_lists[0].settings.second_trigger = SecondTrigger::Stop;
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

/// How a script comes in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sent {
    Together,
    /// Together, a stop of everything being heard in its turn alone.
    Unhushed,
    OneByOne,
}
use Sent::{OneByOne, Together, Unhushed};

/// The show after `script`, all together or each message once those before it have had two ticks.
/// The mixer stands still, so time does.
fn after(script: &[Msg], how: Sent) -> Left {
    play(&[], script, how, false).0
}

/// The states at a tick, and how long a panic's fade still takes then.
type Seen = (Vec<(CueId, CueState)>, Option<u64>);

/// [`after`], with `first` having had its turn before; and what is seen at each tick from `script` on.
/// `moves`: time goes on by a block each tick.
fn play(first: &[Msg], script: &[Msg], how: Sent, moves: bool) -> (Left, Vec<Seen>) {
    heard(first, script, how, moves).0
}

/// [`play`], and the loudest sample of each block from `script` on.
fn heard(first: &[Msg], script: &[Msg], how: Sent, moves: bool) -> ((Left, Vec<Seen>), Vec<f32>) {
    let ahead = first.len();
    let script = &[first, script].concat();
    let file = wav(&dc(48_000, 0.5));
    let ws = the_show(&file);
    let midi = VirtualMidi::with(&["Keys"], &[]);
    let mut config = config(&ws);
    config.midi = MidiConfig::Virtual(midi.clone());
    config.hushes = how != Unhushed;
    let (ctl, mut mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let mut block = vec![0.0; BLOCK as usize * 2];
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
            Unmap => ClientMessage::Command {
                id,
                command: Box::new(Command::SetWorkspaceSetting {
                    setting: WorkspaceSetting::MidiControls {
                        value: Default::default(),
                    },
                }),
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
    let mut seen = Vec::new();
    let mut levels = Vec::new();
    // Those before the script take as many as its files take to be read.
    let mut blocks = 0;
    runner::run_clocked(control, &inbox, clock, |c, _| {
        while let Ok(m) = replies.try_recv() {
            answered += usize::from(matches!(m, ServerMessage::Result { .. }));
        }
        let ready = midi.input_open("Keys")
            && c.midi_listed().is_some()
            && c.probes_pending() == 0
            && c.preloads_pending() == 0;
        let ws = c.workspace();
        let there = |n: &u128| ws.find_cue(id(*n)).is_some();
        let state = |n: u128| (id(n), c.engine().state(id(n)));
        let cues: Vec<_> = CUES.into_iter().filter(there).map(state).collect();
        if sent > Some(ahead) || (ahead == 0 && sent.is_some()) {
            seen.push((
                cues.clone(),
                c.engine().panic_end().map(|end| end - blocks * BLOCK),
            ));
        }
        if moves {
            mixer.process(&mut block, BLOCK as usize);
            blocks += 1;
            if !seen.is_empty() {
                let loudest = block.iter().fold(0.0, |a: f32, x| a.max(x.abs()));
                levels.push(loudest);
            }
        }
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
            left = Some((cues, c.engine().playhead(list_id())));
            inbox_tx.send(Inbox::Shutdown).unwrap();
            return;
        }
        let end = match how {
            Together | Unhushed if done >= ahead => script.len(),
            _ => done + 1,
        };
        script[done..end].iter().for_each(send);
        sent = Some(end);
    });
    ((left.unwrap(), seen), levels)
}

#[track_caller]
fn assert_same(script: &[Msg]) -> Left {
    let left = after(script, Together);
    assert_eq!(left, after(script, OneByOne), "{script:?}");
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
    // The second Escape cuts, whatever started between the two.
    let left = assert_same(&[Note(PANIC), go(), Do(TransportAction::Panic)]);
    assert_eq!(state(&left, 1), idle);
    let left = assert_same(&[Note(4), Note(PANIC), start(5)]);
    assert_eq!((state(&left, 4), state(&left, 5)), (idle, runs));
}

/// What a stop of everything takes the sound of is there for the messages before it: the list's second
/// trigger stops the cue that runs, and the GO that ends an entered group goes on past it.
#[test]
fn the_messages_before_a_stop_find_what_it_will_stop() {
    let stop_all = Do(TransportAction::StopAll);
    for (first, script, stands_by) in [
        (start(4), vec![start_list(), stop_all.clone()], 1),
        (start(20), vec![playhead(22), go(), stop_all.clone()], 31),
    ] {
        for how in [OneByOne, Unhushed, Together] {
            let ((cues, playhead), _) = play(std::slice::from_ref(&first), &script, how, true);
            assert_eq!(playhead, Some(id(stands_by)), "{script:?} {how:?}");
            assert!(cues.iter().all(|c| c.1 == CueState::Idle), "{cues:?}");
        }
    }
}

/// What sounds as a stop of everything arrives falls silent and is not heard again, whatever the
/// messages before the stop do to it; a cue they start is heard until the stop.
#[test]
fn a_stop_of_everything_is_heard_as_it_arrives() {
    let seek = |position| {
        Do(TransportAction::Seek {
            cue: id(1),
            position,
        })
    };
    let fade = Do(TransportAction::Start {
        cue: id(3),
        audition: false,
    });
    let backlog = |n| vec![next(); n];
    let script = |touch: &[Msg], stop: &Msg| {
        [
            &backlog(100)[..],
            touch,
            &backlog(900),
            std::slice::from_ref(stop),
        ]
        .concat()
    };
    let first = [start(1)];
    let stops = [
        Do(TransportAction::StopAll),
        Do(TransportAction::HardStopAll),
        Do(TransportAction::ResetAll),
        Do(TransportAction::Panic),
        Note(PANIC),
    ];
    for stop_all in &stops {
        for touch in [
            vec![],
            vec![pause(1), next(), resume(1)],
            vec![seek(0.1), next(), pause(1), resume(1)],
            vec![fade.clone(), seek(0.2), Delete(2), Undo],
        ] {
            let ((left, _), levels) = heard(&first, &script(&touch, stop_all), Together, true);
            let fades = matches!(stop_all, Do(TransportAction::Panic) | Note(PANIC));
            assert!(levels[0] > 0.4, "{levels:?}");
            if !fades {
                assert!(
                    levels[4..].iter().all(|x| *x == 0.0),
                    "{stop_all:?} {touch:?} {levels:?}"
                );
            }
            let rises = levels.windows(2).position(|w| w[1] > w[0] + 1e-6);
            assert_eq!(rises, None, "{stop_all:?} {touch:?} {levels:?}");
            assert!(left.0.iter().all(|c| c.1 != CueState::Running));
        }
        // Started anew: it is another run.
        let touch = [stop(1), start(1)];
        let (_, levels) = heard(&first, &script(&touch, stop_all), Together, true);
        let again = levels.iter().rposition(|x| *x > 0.4).unwrap();
        assert!((190..=205).contains(&again), "{stop_all:?} {again}");
    }
    // An audition's too.
    let audition = Do(TransportAction::Start {
        cue: id(1),
        audition: true,
    });
    let (_, levels) = heard(&[audition], &script(&[], &stops[0]), Together, true);
    assert!(
        levels[0] > 0.4 && levels[4..].iter().all(|x| *x == 0.0),
        "{levels:?}"
    );
    // The second Escape in line cuts.
    let two = [&backlog(1000)[..], &[stops[3].clone(), stops[3].clone()]].concat();
    let (_, levels) = heard(&first, &two, Together, true);
    assert!(levels[4..].iter().all(|x| *x == 0.0), "{levels:?}");
}

/// What was hushed for a stop is stopped, also when the messages before it left nothing to ask for it.
#[test]
fn a_stop_that_was_heard_always_comes() {
    let first = [start(1), start(4)];
    let script = [&[Unmap, Note(PANIC)][..], &vec![next(); 100]].concat();
    let ((left, _), levels) = heard(&first, &script, Together, true);
    assert!(left.0.iter().all(|c| c.1 != CueState::Running), "{left:?}");
    assert!(levels.last() < levels.first(), "{levels:?}");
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
        1 => prop::sample::select(&CUES[..]).prop_map(playhead),
        2 => Just(start_list()),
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
        script in prop::collection::vec(messages(), 1..25),
        moves: bool,
    ) {
        prop_assert_eq!(after(&script, Together), after(&script, OneByOne));
        // Each tick finds the show as it would without a hush.
        prop_assert_eq!(play(&[], &script, Together, moves), play(&[], &script, Unhushed, moves));
    }
}
