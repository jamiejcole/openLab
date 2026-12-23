// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Stops and pauses against the commands that arrived before them and still wait for their turn,
//! through the device loop: messages from the app, OSC, MIDI and a hotkey in one order of arrival.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, HotkeyPhase, LogKind, Outcome, RequestId, ServerMessage, TransportAction,
};
use openlab_core::{
    ByteMatch, CueKind, CueState, Hotkey, MidiCommand, MidiControl, MidiTrigger, Modifiers,
    OscControlAction, TriggerChannel, Workspace,
};
use openlab_engine::control::midi::{MidiConfig, VirtualMidi};
use openlab_engine::control::{
    Backend, Control, Inbox, ManualClock, OUTBOUND_CAPACITY, outbound_channel, reply_channel,
    runner,
};
use proptest::prelude::*;

/// A message, by the way it comes.
#[derive(Clone, Debug)]
enum Msg {
    App(TransportAction),
    Osc(TransportAction),
    /// A note at full velocity.
    Note(u8),
    /// As many MIDI messages as one turn acts on, which do nothing: what is played next waits.
    Burst,
    /// Fires cue 7, a Stop cue aimed at cue 3.
    Key,
}

const PANIC: u8 = 20;
const PAUSE_ALL: u8 = 21;
const RESUME_ALL: u8 = 22;
type Turn = (i64, u8, usize);
const EPOCH_MS: i64 = 1_700_000_000_000;
/// Cues 1 to 6 last for ever as far as these tests go, but for 5, a Start cue aimed at 6.
const LASTING: u128 = 6;

fn start_of(n: u128) -> TransportAction {
    TransportAction::Start {
        cue: id(n),
        audition: false,
    }
}

fn go_of(n: u128) -> TransportAction {
    TransportAction::GoFrom {
        list: list_id(),
        cue: id(n),
        audition: false,
    }
}

fn stop_of(n: u128) -> TransportAction {
    TransportAction::Stop {
        cue: id(n),
        fade_out: None,
    }
}

fn pause_of(n: u128) -> TransportAction {
    TransportAction::Pause { cue: id(n) }
}

fn resume_of(n: u128) -> TransportAction {
    TransportAction::Resume { cue: id(n) }
}

fn key() -> Hotkey {
    Hotkey {
        key: "k".into(),
        modifiers: Modifiers::default(),
    }
}

/// Notes 1 to 4 start the cues with those numbers; the workspace's controls are the notes above.
fn show_of_lasting_cues() -> Workspace {
    let lasting = |n| {
        let mut c = cue(n, CueKind::Wait { duration: 9000.0 });
        if n <= 4 {
            c.triggers.midi = MidiTrigger {
                enabled: true,
                command: MidiCommand::NoteOn,
                channel: TriggerChannel::Any,
                byte1: ByteMatch::Is(n as u8),
                byte2: ByteMatch::Is(127),
            };
        }
        if n == 5 {
            c.kind = CueKind::Start {
                target: Some(id(6)),
            };
        }
        c
    };
    let mut cues: Vec<_> = (1..=LASTING).map(lasting).collect();
    let mut stop = cue(
        7,
        CueKind::Stop {
            target: Some(id(3)),
        },
    );
    stop.triggers.hotkey = Some(key());
    cues.push(stop);
    let mut ws = workspace(cues);
    ws.settings.log_midi_in = true;
    ws.settings.midi_controls.musical = true;
    ws.settings.midi_controls.controls = [
        (OscControlAction::PanicAll, PANIC),
        (OscControlAction::PauseAll, PAUSE_ALL),
        (OscControlAction::ResumeAll, RESUME_ALL),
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

/// The state of cues 1 to 6 once `first`, and then `script`, which arrives at one moment, have had
/// their turns; and when each of the script had its own (one that was void, was told so).
/// The loop handles some five messages a wake.
fn after(first: &[Msg], script: &[Msg]) -> (Vec<CueState>, Vec<Turn>) {
    let ws = show_of_lasting_cues();
    let midi = VirtualMidi::with(&["Keys"], &[]);
    let mut config = config(&ws);
    let steps = ManualClock::new(EPOCH_MS);
    config.clock = steps.clock();
    config.midi = MidiConfig::Virtual(midi.clone());
    let (ctl, _mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
    let offline = Backend::Offline;
    let control = Control::new(ws, ctl, offline, config, inbox_tx.clone(), out_tx).unwrap();
    let doc = control.doc_ids()[0];
    let (reply, mut replies) = reply_channel();
    let transport = |n: usize, action: &TransportAction| Inbox::Conn {
        doc: Some(doc),
        message: ClientMessage::Transport {
            id: RequestId(n as u64),
            action: action.clone(),
        },
        reply: reply.clone(),
    };
    let send = |n: usize, from: &Msg| {
        let send = |msg| inbox_tx.send(msg).unwrap();
        match from {
            Msg::App(action) => send(transport(n, action)),
            Msg::Osc(action) => send(Inbox::Osc(Box::new(transport(n, action)))),
            Msg::Note(note) => assert!(midi.receive("Keys", &[0x90, *note, 127])),
            Msg::Burst => assert!(midi.receive("Keys", &[0xF1, 0].repeat(64))),
            Msg::Key => send(Inbox::Conn {
                doc: None,
                message: ClientMessage::Hotkey {
                    id: RequestId(n as u64),
                    key: key().key,
                    modifiers: key().modifiers,
                    phase: HotkeyPhase::Down,
                },
                reply: reply.clone(),
            }),
        }
    };
    let answered = |all: &[Msg]| {
        (all.iter())
            .filter(|msg| !matches!(msg, Msg::Note(_) | Msg::Burst))
            .count()
    };
    // Read once per message: the step at which each was answered; the log's rows carry it too.
    let mut ms = 0;
    let answers = RefCell::new(BTreeMap::new());
    let clock = || {
        while let Ok(m) = replies.try_recv() {
            if let ServerMessage::Result { id, outcome } = m {
                // What a stop takes out of the line goes after it, in its step.
                let void = matches!(outcome, Outcome::Error(_));
                let turn = (ms, if void { 2 } else { 0 }, id.0 as usize);
                answers.borrow_mut().insert(id.0 as usize, turn);
            }
        }
        ms += 1;
        steps.set(EPOCH_MS + ms);
        Duration::from_millis(ms as u64)
    };
    let mut sent = 0;
    let mut end = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    runner::run_clocked(control, &inbox, clock, |c, _| {
        assert!(std::time::Instant::now() < deadline, "no end: {script:?}");
        let done = answers.borrow().len();
        if sent == 0 && midi.input_open("Keys") {
            (first.iter().enumerate()).for_each(|(n, msg)| send(1000 + n, msg));
            sent = 1;
        } else if sent == 1 && done == answered(first) && !c.midi_input_waiting() {
            script.iter().enumerate().for_each(|(n, msg)| send(n, msg));
            sent = 2;
        } else if sent == 2
            && done == answered(first) + answered(script)
            && !c.midi_input_waiting()
            && end.is_none()
        {
            let states = (1..=LASTING).map(|n| c.engine().state(id(n))).collect();
            let mut notes = (c.show_log().tail(5000).into_iter())
                .filter(|row| row.kind == LogKind::MidiIn)
                .map(|row| row.time_ms as i64 - EPOCH_MS);
            let turns = (script.iter().enumerate())
                .map(|(n, msg)| match msg {
                    // In a tick, which comes after the messages of its step.
                    Msg::Note(_) => (notes.next().unwrap(), 1, n),
                    Msg::Burst => (0, 0, n),
                    _ => answers.borrow()[&n],
                })
                .collect();
            end = Some((states, turns));
            inbox_tx.send(Inbox::Shutdown).unwrap();
        }
    });
    end.unwrap()
}

#[track_caller]
fn state_after(first: &[Msg], script: &[Msg], n: u128) -> CueState {
    after(first, script).0[n as usize - 1]
}

/// A Resume All waits while the app pauses a cue: the cue stays paused, and can be resumed.
#[test]
fn a_waiting_resume_all_leaves_a_cue_paused_after_it_paused() {
    use Msg::{App, Osc};
    let first = [
        App(start_of(1)),
        App(start_of(2)),
        App(pause_of(1)),
        App(pause_of(2)),
    ];
    let mut script = vec![Osc(TransportAction::ResumeAll), App(pause_of(1))];
    let (states, _) = after(&first, &script);
    assert_eq!(states[..2], [CueState::Paused, CueState::Running]);
    // Sent once the Resume All has had its turn.
    script.push(Osc(resume_of(1)));
    assert_eq!(state_after(&first, &script, 1), CueState::Running);
}

/// A stop voids what waits in the lines of the others, by whatever it comes: a MIDI panic, and a
/// key that fires a Stop cue. What arrives after it plays.
#[test]
fn a_midi_panic_and_a_stop_cues_key_void_the_osc_starts_before_them() {
    use Msg::{Key, Note, Osc};
    for stop in [Note(PANIC), Key, Note(PAUSE_ALL)] {
        let mut script = vec![Osc(TransportAction::PlayheadNext { list: list_id() }); 40];
        script.extend([Osc(start_of(3)), stop.clone(), Osc(start_of(4))]);
        let (states, _) = after(&[], &script);
        assert_eq!(states[2], CueState::Idle, "{stop:?}");
        assert_eq!(states[3], CueState::Running, "{stop:?}");
    }
    // And the MIDI that waits is void by an OSC panic.
    let script = [
        Msg::Burst,
        Msg::Burst,
        Note(1),
        Osc(TransportAction::Panic),
        Osc(start_of(2)),
    ];
    let (states, _) = after(&[], &script);
    assert_eq!(states[..2], [CueState::Idle, CueState::Running]);
}

/// Order is by arrival, also of what comes in the same wake.
#[test]
fn a_note_played_after_a_stop_in_the_same_wake_starts_its_cue() {
    use Msg::{App, Burst, Note};
    let script = [
        Burst,
        App(TransportAction::StopAll),
        Note(1),
        App(stop_of(2)),
        Note(2),
    ];
    let (states, _) = after(&[], &script);
    assert_eq!(states[..2], [CueState::Running; 2]);
}

/// What one message does in the model.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    Start(Vec<u128>),
    Resume(Vec<u128>),
    Pause(Vec<u128>),
    Stop(Vec<u128>),
    Nothing,
}

impl Act {
    fn cues(&self) -> &[u128] {
        match self {
            Self::Start(c) | Self::Resume(c) | Self::Pause(c) | Self::Stop(c) => c,
            Self::Nothing => &[],
        }
    }
}

fn act_of(from: &Msg) -> Act {
    let all = || (1..=LASTING).collect::<Vec<_>>();
    let number = |cue: &openlab_core::CueId| (1..=9).find(|n| id(*n) == *cue).unwrap();
    match from {
        Msg::App(action) | Msg::Osc(action) => match action {
            TransportAction::GoFrom { cue, .. } if *cue == id(5) => Act::Start(vec![6]),
            TransportAction::Start { cue, .. } | TransportAction::GoFrom { cue, .. } => {
                Act::Start(vec![number(cue)])
            }
            TransportAction::Resume { cue } => Act::Resume(vec![number(cue)]),
            TransportAction::ResumeAll => Act::Resume(all()),
            TransportAction::Pause { cue } => Act::Pause(vec![number(cue)]),
            TransportAction::PauseAll => Act::Pause(all()),
            TransportAction::Batch { actions } => {
                let cues = actions.iter().filter_map(TransportAction::batch_cue);
                Act::Stop(cues.map(|cue| number(&cue)).collect())
            }
            action => Act::Stop(
                action
                    .batch_cue()
                    .map_or_else(all, |cue| vec![number(&cue)]),
            ),
        },
        Msg::Note(PANIC) => Act::Stop(all()),
        Msg::Note(PAUSE_ALL) => Act::Pause(all()),
        Msg::Note(RESUME_ALL) => Act::Resume(all()),
        Msg::Note(n) => Act::Start(vec![u128::from(*n)]),
        Msg::Key => Act::Stop(vec![3]),
        Msg::Burst => Act::Nothing,
    }
}

/// Everything done in the order it arrived. The one difference that is meant: the pause of a cue
/// whose every start was still waiting calls the start off, so the cue is idle and not paused.
fn model(script: &[Msg], turns: &[Turn]) -> Vec<CueState> {
    let waited_at = |a: usize, b: usize| turns[a] > turns[b];
    let mut cues = vec![(CueState::Idle, Vec::new()); LASTING as usize];
    for (now, from) in script.iter().enumerate() {
        let act = act_of(from);
        for &n in act.cues() {
            let (state, starts) = &mut cues[n as usize - 1];
            match &act {
                Act::Start(_) => {
                    *state = CueState::Running;
                    starts.push(now);
                }
                Act::Resume(_) if *state == CueState::Paused => *state = CueState::Running,
                Act::Pause(_) if starts.iter().all(|s| waited_at(*s, now)) => {
                    (*state, *starts) = (CueState::Idle, Vec::new());
                }
                Act::Pause(_) => *state = CueState::Paused,
                Act::Stop(_) => (*state, *starts) = (CueState::Idle, Vec::new()),
                Act::Resume(_) | Act::Nothing => {}
            }
        }
    }
    cues.into_iter().map(|(state, _)| state).collect()
}

/// The cues that a waiting stop or pause may have silenced though something started them after it:
/// it is never void, so it acts at its turn.
fn overtaken(script: &[Msg], turns: &[Turn]) -> BTreeSet<u128> {
    let acts: Vec<Act> = script.iter().map(act_of).collect();
    let mut cues = BTreeSet::new();
    for (at, stop) in acts.iter().enumerate() {
        if !matches!(stop, Act::Stop(_) | Act::Pause(_)) {
            continue;
        }
        for (later, start) in acts.iter().enumerate().skip(at + 1) {
            if matches!(start, Act::Start(_) | Act::Resume(_)) && turns[later] < turns[at] {
                let both = start.cues().iter().filter(|n| stop.cues().contains(n));
                cues.extend(both.copied());
            }
        }
    }
    cues
}

fn messages() -> impl Strategy<Value = Msg> {
    let named = 1..=4u128;
    let action = prop_oneof![
        4 => named.clone().prop_map(start_of),
        3 => (1..=5u128).prop_map(go_of),
        2 => named.clone().prop_map(resume_of),
        1 => Just(TransportAction::ResumeAll),
        2 => prop_oneof![named.clone(), Just(6)].prop_map(stop_of),
        1 => named.clone().prop_map(|n| TransportAction::HardStop { cue: id(n) }),
        1 => (named.clone(), named.clone()).prop_map(|(a, b)| TransportAction::Batch {
            actions: vec![stop_of(a), stop_of(b)],
        }),
        2 => prop_oneof![named, Just(6)].prop_map(pause_of),
        1 => Just(TransportAction::PauseAll),
        1 => Just(TransportAction::StopAll),
        1 => Just(TransportAction::HardStopAll),
        1 => Just(TransportAction::Panic),
    ];
    let note = prop_oneof![
        5 => 1..=4u8,
        1 => Just(PANIC),
        1 => Just(PAUSE_ALL),
        1 => Just(RESUME_ALL),
    ];
    prop_oneof![
        5 => action.clone().prop_map(Msg::Osc),
        3 => action.prop_map(Msg::App),
        3 => note.prop_map(Msg::Note),
        2 => Just(Msg::Burst),
        1 => Just(Msg::Key),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, failure_persistence: None, ..ProptestConfig::default() })]

    /// Starts, stops, pauses and resumes at random over the lines leave each cue as if everything
    /// had been done in the order it arrived.
    #[test]
    fn the_lines_end_as_if_all_was_done_in_the_order_it_arrived(
        script in prop::collection::vec(messages(), 1..30)
    ) {
        let (states, turns) = after(&[], &script);
        let model = model(&script, &turns);
        let overtaken = overtaken(&script, &turns);
        for n in 1..=LASTING {
            let (is, should) = (states[n as usize - 1], model[n as usize - 1]);
            if overtaken.contains(&n) {
                prop_assert!(is != CueState::Running || should == is, "cue {} {:?}", n, turns);
            } else {
                prop_assert_eq!(is, should, "cue {} {:?}", n, turns);
            }
        }
    }
}
