// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Starts that wait for their turn against the stops and starts that arrive after them, through the
//! device loop: messages from the app, OSC, MIDI and a hotkey in one order of arrival.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, HotkeyPhase, RequestId, ServerMessage, TransportAction,
};
use openlab_core::{
    ByteMatch, Cue, CueKind, CueListId, CueState, FadeAndStopOthers, GroupMode, Hotkey,
    MidiCommand, MidiControl, MidiTrigger, Modifiers, OscControlAction, OthersScope, SecondTrigger,
    TriggerChannel, Workspace,
};
use openlab_engine::control::midi::{MIDI_EVENTS_PER_TURN, MidiConfig, VirtualMidi};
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
    /// A note at full velocity: the cue of that number, or one of the controls below.
    Note(u8),
    /// The end of note [`HELD`].
    NoteOff,
    /// As many MIDI starts as one turn carries out, of a cue the tests leave out: what is played
    /// next waits.
    Burst,
    /// The hotkey of the Stop cue.
    Key,
}
use Msg::{App, Burst, Key, Note, NoteOff, Osc};

const PANIC: u8 = 100;
const PAUSE_ALL: u8 = 101;
const RESUME_ALL: u8 = 102;
const FILLER: u8 = 9;

/// Its second trigger is a stop, on release too.
const HELD: u8 = 4;
/// A Start cue aimed at 6.
const STARTS_6: u128 = 5;
/// A Stop cue aimed at 3.
const STOPS_3: u128 = 7;
/// Fades and stops all others, in no time.
const ALONE: u128 = 8;
/// A group of 11 and 12, started together; started again, it is cut and starts afresh.
const GROUP: u128 = 10;
/// The cues that last for ever as far as these tests go. The last two are the second list's, whose
/// own start stops the cues of the first, or its own if one runs.
const LASTING: [u128; 10] = [1, 2, 3, 4, 6, ALONE, 11, 12, 21, 22];

fn second_list() -> CueListId {
    CueListId(uuid::Uuid::from_u128(901))
}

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

fn hard_stop_of(n: u128) -> TransportAction {
    TransportAction::HardStop { cue: id(n) }
}

fn pause_of(n: u128) -> TransportAction {
    TransportAction::Pause { cue: id(n) }
}

fn resume_of(n: u128) -> TransportAction {
    TransportAction::Resume { cue: id(n) }
}

fn list_start() -> TransportAction {
    TransportAction::StartList {
        list: second_list(),
    }
}

fn key() -> Hotkey {
    Hotkey {
        key: "k".into(),
        modifiers: Modifiers::default(),
    }
}

fn the_show() -> Workspace {
    let lasting = |n| cue(n, CueKind::Wait { duration: 9000.0 });
    let keyed = |mut c: Cue, n: u8| {
        c.triggers.midi = MidiTrigger {
            enabled: true,
            command: MidiCommand::NoteOn,
            channel: TriggerChannel::Any,
            byte1: ByteMatch::Is(n),
            byte2: ByteMatch::Is(127),
        };
        c
    };
    let others = FadeAndStopOthers {
        enabled: true,
        scope: OthersScope::All,
        duration: 0.0,
    };
    let mut held = keyed(lasting(HELD.into()), HELD);
    held.second_trigger = SecondTrigger::Stop;
    held.second_trigger_on_release = true;
    let (target, stopped) = (Some(id(6)), Some(id(3)));
    let mut stop = keyed(cue(STOPS_3, CueKind::Stop { target: stopped }), 7);
    stop.triggers.hotkey = Some(key());
    let mut alone = keyed(lasting(ALONE), 8);
    alone.fade_and_stop_others = others;
    let mode = GroupMode::Timeline;
    let children = vec![keyed(lasting(11), 11), lasting(12)];
    let mut group = keyed(cue(GROUP, CueKind::Group { mode, children }), 10);
    group.second_trigger = SecondTrigger::HardStopAndRestart;
    let mut ws = workspace(vec![
        keyed(lasting(1), 1),
        keyed(lasting(2), 2),
        keyed(lasting(3), 3),
        held,
        cue(STARTS_6, CueKind::Start { target }),
        lasting(6),
        stop,
        alone,
        keyed(lasting(9), FILLER),
        group,
    ]);
    let mut second = ws.cue_lists[0].clone();
    second.id = second_list();
    second.cues = vec![lasting(21), lasting(22)];
    second.settings.second_trigger = SecondTrigger::Stop;
    second.settings.fade_and_stop_others = others;
    ws.cue_lists.push(second);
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

/// What the loop is seen to do.
#[derive(Clone, Debug)]
enum Seen {
    /// The message was carried out, or found void.
    Answer(usize),
    /// So many of the messages have come out of the inbox.
    Out(usize),
    /// A tick, after which so many MIDI messages wait.
    Tick(usize),
    /// Time went on by a block.
    Block,
}

type States = BTreeMap<u128, CueState>;

/// The states of the lasting cues once `first`, and then `script`, which arrives at one moment, have
/// had their turns; and what the
/// loop did from the script on, its messages numbered after the first's. The loop handles some five
/// messages a wake.
fn after(first: &[Msg], script: &[Msg]) -> (States, Vec<Seen>) {
    let ws = the_show();
    let midi = VirtualMidi::with(&["Keys"], &[]);
    let mut config = config(&ws);
    let steps = ManualClock::new(0);
    config.clock = steps.clock();
    config.midi = MidiConfig::Virtual(midi.clone());
    let (ctl, mut mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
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
        let play = |bytes: &[u8]| assert!(midi.receive("Keys", bytes));
        match from {
            App(action) => send(transport(n, action)),
            Osc(action) => send(Inbox::Osc(Box::new(transport(n, action)))),
            Note(note) => play(&[0x90, *note, 127]),
            NoteOff => play(&[0x80, HELD, 0]),
            Burst => play(&[0x90, FILLER, 127].repeat(MIDI_EVENTS_PER_TURN)),
            Key => send(Inbox::Conn {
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
    let seen = RefCell::new(Vec::new());
    // The messages of the script in the inbox as it was sent.
    let all = Cell::new(0);
    let look = RefCell::new(|| {
        while let Ok(m) = replies.try_recv() {
            if let ServerMessage::Result { id, .. } = m {
                seen.borrow_mut().push(Seen::Answer(id.0 as usize));
            }
        }
        let out = all.get() - inbox.len().min(all.get());
        seen.borrow_mut().push(Seen::Out(out));
    });
    let mut ms = 0;
    let mut block = vec![0.0; BLOCK as usize * 2];
    // After each message but the last of a wake, and after each tick.
    let play = RefCell::new(|| {
        mixer.process(&mut block, BLOCK as usize);
        seen.borrow_mut().push(Seen::Block);
    });
    let clock = || {
        look.borrow_mut()();
        play.borrow_mut()();
        ms += 1;
        steps.set(ms);
        Duration::from_millis(ms as u64)
    };
    let (mut sent, mut wakes, mut end) = (0, 0, None);
    runner::run_clocked(control, &inbox, clock, |c, _| {
        wakes += 1;
        assert!(wakes < 10_000, "no end: {script:?}");
        look.borrow_mut()();
        seen.borrow_mut().push(Seen::Tick(c.midi_in_line()));
        play.borrow_mut()();
        let answered = |all: &[Msg]| {
            let midi = |msg: &&Msg| !matches!(msg, Note(_) | NoteOff | Burst);
            all.iter().filter(midi).count()
        };
        let done = (seen.borrow().iter())
            .filter(|s| matches!(s, Seen::Answer(_)))
            .count();
        if sent == 0 && midi.input_open("Keys") && c.midi_listed().is_some() {
            (first.iter().enumerate()).for_each(|(n, msg)| send(n, msg));
            sent = 1;
        } else if sent == 1
            && done == answered(first)
            && !c.midi_input_waiting()
            && inbox.is_empty()
        {
            // What was seen is the script's from here.
            seen.borrow_mut().clear();
            (script.iter().enumerate()).for_each(|(n, msg)| send(first.len() + n, msg));
            all.set(script.len());
            sent = 2;
        } else if sent == 2 && done == answered(script) && !c.midi_input_waiting() && end.is_none()
        {
            end = Some(LASTING.map(|n| (n, c.engine().state(id(n)))).into());
            inbox_tx.send(Inbox::Shutdown).unwrap();
        }
    });
    (end.unwrap(), seen.into_inner())
}

/// The cues that run after `first` and then `script`.
fn running(first: &[Msg], script: &[Msg]) -> Vec<u128> {
    let (states, _) = after(first, script);
    let runs = |(n, state): (u128, CueState)| (state == CueState::Running).then_some(n);
    states.into_iter().filter_map(runs).collect()
}

/// More OSC messages than a wake carries out: an OSC start after them waits for the app's.
fn busy() -> Vec<Msg> {
    vec![Osc(TransportAction::PlayheadNext { list: list_id() }); 40]
}

fn with(mut before: Vec<Msg>, then: impl IntoIterator<Item = Msg>) -> Vec<Msg> {
    before.extend(then);
    before
}

/// A stop from OSC or MIDI is carried out as it arrives, not at the end of a line: what the operator
/// starts after it plays on.
#[test]
fn a_start_made_after_a_stop_plays_whatever_waits() {
    for stop in [
        Osc(stop_of(1)),
        Osc(TransportAction::Panic),
        Osc(TransportAction::PauseAll),
        Osc(start_of(STOPS_3)),
        Note(PANIC),
        Note(PAUSE_ALL),
        Note(7),
    ] {
        let script = with(busy(), [Burst, Burst, stop.clone(), App(start_of(1))]);
        assert_eq!(running(&[], &script), [1], "{stop:?}");
        let script = with(busy(), [Burst, Burst, App(start_of(3)), stop.clone()]);
        let stays: &[u128] = if matches!(&stop, Osc(a) if *a == stop_of(1)) {
            &[3]
        } else {
            &[]
        };
        assert_eq!(running(&[], &script), stays, "{stop:?}");
    }
}

/// "Fade and stop others" and a list's own start are stops as any: the starts that waited as they
/// were made are void, those that arrive after play.
#[test]
fn a_start_that_stops_the_others_voids_the_waiting_starts_too() {
    for wait in [Osc(start_of(1)), Note(1), Osc(go_of(1))] {
        let script = |by| {
            with(
                busy(),
                [Burst, Burst, wait.clone(), App(by), Osc(start_of(2))],
            )
        };
        assert_eq!(running(&[], &script(start_of(ALONE))), [2, ALONE]);
        assert_eq!(running(&[], &script(list_start())), [2, 21]);
    }
    // The list's second start stops its own cues, one that waits to start among them.
    let first = [App(list_start())];
    let script = with(busy(), [Osc(start_of(22)), App(list_start())]);
    assert_eq!(running(&first, &script), []);
}

/// What an audition stops is an audition: a cue of the show plays on, and the show's starts that wait
/// have their turn.
#[test]
fn an_auditions_stop_touches_neither_the_show_nor_its_waiting_starts() {
    let first = [App(start_of(2))];
    for n in [STOPS_3, ALONE] {
        let audition = TransportAction::Start {
            cue: id(n),
            audition: true,
        };
        for by in [App(audition.clone()), Osc(audition)] {
            let starts = [Osc(start_of(3)), Note(1)];
            let script = with(with(busy(), [Burst, Burst]), starts);
            let script = with(script, [by.clone()]);
            assert_eq!(running(&first, &script), [1, 2, 3], "{by:?}");
        }
    }
}

/// The start of a group that runs waits while the app stops a cue in it and starts it again: the group
/// is not cut and started afresh under it.
#[test]
fn a_waiting_start_of_a_group_leaves_a_child_started_since() {
    let first = [App(start_of(GROUP))];
    for wait in [Osc(start_of(GROUP)), Note(10), Osc(go_of(GROUP))] {
        let mut script = with(busy(), [Burst, Burst, wait]);
        script.extend([App(stop_of(12)), App(start_of(12))]);
        assert_eq!(running(&first, &script), [11, 12]);
    }
}

/// With more starts waiting than there is room for, a MIDI or OSC stop still stops, one made by a
/// key's release or by the start of a Stop cue too, and the starts past the room are refused.
#[test]
fn a_stop_gets_through_a_full_line() {
    let first = [App(start_of(3)), App(start_of(HELD.into()))];
    // As many packets as notes, and as few.
    let mut packets = vec![Note(FILLER); 520];
    packets.push(Note(PANIC));
    assert_eq!(running(&first, &packets), []);
    // The last three of a wake, so that no tick makes room before the note.
    let mut full = vec![Burst; 23];
    full.push(Note(1));
    for (stop, stopped) in [
        (Note(PANIC), &[][..]),
        (NoteOff, &[3]),
        (Note(7), &[4]),
        (Osc(TransportAction::StopAll), &[]),
        (Osc(hard_stop_of(3)), &[4]),
    ] {
        let script = with(full.clone(), [stop.clone()]);
        assert_eq!(running(&first, &script), stopped, "{stop:?}");
    }
}

/// A panic at the end of one packet that holds more messages than are handed over at once.
#[test]
fn a_panic_at_the_end_of_a_long_packet_stops_the_show() {
    let ws = the_show();
    let midi = VirtualMidi::with(&["Keys"], &[]);
    let mut config = config(&ws);
    config.midi = MidiConfig::Virtual(midi.clone());
    let mut s = show_with(ws, config);
    assert!(s.wait_for(|_| midi.input_open("Keys")));
    s.transport(start_of(3));
    let mut packet = [0x90, FILLER, 127].repeat(1000);
    packet.extend([0x90, PANIC, 127]);
    assert!(midi.receive("Keys", &packet));
    s.tick();
    assert_eq!(s.control().engine().state(id(3)), CueState::Idle);
}

/// The end of a key that comes before its press has had its turn ends it.
#[test]
fn a_key_let_go_of_before_its_press_has_its_turn_starts_nothing() {
    assert_eq!(running(&[], &[Burst, Burst, Note(HELD), NoteOff]), []);
    assert_eq!(running(&[], &[Burst, Burst, Note(HELD)]), [4]);
}

/// A Resume All waits while the app pauses a cue: the cue stays paused, and can be resumed.
#[test]
fn a_waiting_resume_all_leaves_a_cue_paused_after_it_paused() {
    let first = [
        App(start_of(1)),
        App(start_of(2)),
        App(TransportAction::PauseAll),
    ];
    let mut script = with(busy(), [Osc(TransportAction::ResumeAll), App(pause_of(1))]);
    assert_eq!(running(&first, &script), [2]);
    script.push(Osc(resume_of(1)));
    assert_eq!(running(&first, &script), [1, 2]);
}

/// The five rules, plainly: what each cue does, and the last message that started it and the last
/// that stopped or paused it, or would have had it run.
#[derive(Default)]
struct Model {
    states: States,
    started: BTreeMap<u128, usize>,
    stopped: BTreeMap<u128, usize>,
    /// The last stop or pause of the whole show.
    show: usize,
    /// How many cues of the second list its GOs have passed.
    passed: usize,
    /// The blocks of time so far, and when the group last started: what comes at the same time does
    /// not start it again.
    now: usize,
    group_since: Option<usize>,
}

/// Every cue but the filler.
fn every_cue() -> BTreeSet<u128> {
    let others = [STARTS_6, STOPS_3, GROUP];
    LASTING.into_iter().chain(others).collect()
}

/// The cue and what is in it.
fn tree(cue: u128) -> BTreeSet<u128> {
    let inside: &[u128] = if cue == GROUP { &[11, 12] } else { &[] };
    inside.iter().copied().chain([cue]).collect()
}

fn number(cue: &openlab_core::CueId) -> u128 {
    every_cue().into_iter().find(|n| id(*n) == *cue).unwrap()
}

/// A message under way: its place in the order of arrival, and whether it waited for its turn.
#[derive(Clone, Copy)]
struct Turn {
    at: usize,
    waited: bool,
}

impl Turn {
    fn overtaken_by(self, last: &BTreeMap<u128, usize>, cue: u128) -> bool {
        self.waited && last.get(&cue).is_some_and(|at| *at > self.at)
    }
}

impl Model {
    fn state(&self, cue: u128) -> CueState {
        self.states.get(&cue).copied().unwrap_or(CueState::Idle)
    }

    fn active(&self, cue: u128) -> bool {
        self.state(cue) != CueState::Idle
    }

    /// Rule 4: something later has started, stopped or restarted the cue.
    fn late(&self, turn: Turn, cue: u128) -> bool {
        turn.overtaken_by(&self.started, cue) || turn.overtaken_by(&self.stopped, cue)
    }

    /// Rules 1 and 3: what runs becomes `to`, and what is covered is noted whether or not it runs.
    fn halt(&mut self, turn: Turn, cues: &BTreeSet<u128>, to: CueState) {
        for &cue in cues {
            if self.active(cue) && !turn.overtaken_by(&self.started, cue) {
                self.states.insert(cue, to);
            }
            let last = self.stopped.entry(cue).or_default();
            *last = turn.at.max(*last);
        }
        if !self.active(11) && !self.active(12) {
            self.states.insert(GROUP, CueState::Idle);
        }
    }

    fn runs(&mut self, turn: Turn, cue: u128) {
        self.states.insert(cue, CueState::Running);
        self.started.insert(cue, turn.at);
    }

    fn start(&mut self, turn: Turn, cue: u128) {
        let cut = cue == GROUP && self.state(GROUP) == CueState::Running;
        if cut && self.group_since == Some(self.now) {
            return;
        }
        if self.late(turn, cue) || (cut && [11, 12].iter().any(|n| self.late(turn, *n))) {
            return;
        }
        match self.state(cue) {
            CueState::Paused => return self.runs(turn, cue),
            CueState::Running if cue == u128::from(HELD) => {
                return self.halt(turn, &tree(cue), CueState::Idle);
            }
            CueState::Running if cue == GROUP => self.halt(turn, &tree(GROUP), CueState::Idle),
            CueState::Running => return,
            _ => {}
        }
        self.runs(turn, cue);
        match cue {
            STARTS_6 | STOPS_3 => {
                self.states.insert(cue, CueState::Idle);
                if cue == STARTS_6 {
                    self.start(turn, 6);
                } else {
                    self.halt(turn, &tree(3), CueState::Idle);
                }
            }
            GROUP => {
                self.group_since = Some(self.now);
                self.start(turn, 11);
                self.start(turn, 12);
                if !self.active(11) && !self.active(12) {
                    self.states.insert(GROUP, CueState::Idle);
                }
            }
            ALONE => {
                let mut others = every_cue();
                others.remove(&ALONE);
                self.halt(turn, &others, CueState::Idle);
            }
            _ => {}
        }
    }

    fn start_list(&mut self, turn: Turn) {
        let own = BTreeSet::from([21, 22]);
        if (own.iter()).any(|n| self.active(*n) && !turn.overtaken_by(&self.started, *n)) {
            return self.halt(turn, &own, CueState::Idle);
        }
        let Some(&next) = [21, 22].get(self.passed) else {
            return;
        };
        self.passed += 1;
        if !self.late(turn, next) {
            let others = every_cue().difference(&own).copied().collect();
            self.halt(turn, &others, CueState::Idle);
            self.start(turn, next);
        }
    }

    fn halt_all(&mut self, turn: Turn, to: CueState) {
        self.halt(turn, &every_cue(), to);
        self.show = turn.at;
    }

    fn resume(&mut self, turn: Turn, cues: &BTreeSet<u128>) {
        for &cue in cues {
            if self.state(cue) == CueState::Paused && !self.late(turn, cue) {
                self.runs(turn, cue);
            }
        }
    }

    fn act(&mut self, turn: Turn, action: &TransportAction) {
        let void = turn.waited && self.show > turn.at;
        let idle = CueState::Idle;
        match action {
            TransportAction::Start { cue, .. } => self.start(turn, number(cue)),
            TransportAction::GoFrom { cue, .. } if !void => self.start(turn, number(cue)),
            TransportAction::StartList { .. } if !void => self.start_list(turn),
            TransportAction::Resume { cue } => self.resume(turn, &tree(number(cue))),
            TransportAction::ResumeAll if !void => self.resume(turn, &every_cue()),
            TransportAction::Stop { cue, .. }
            | TransportAction::HardStop { cue }
            | TransportAction::Reset { cue }
            | TransportAction::PanicCue { cue }
            | TransportAction::TriggerReleased { cue } => {
                self.halt(turn, &tree(number(cue)), idle);
            }
            TransportAction::Pause { cue } => {
                self.halt(turn, &tree(number(cue)), CueState::Paused);
            }
            TransportAction::PauseAll => self.halt_all(turn, CueState::Paused),
            TransportAction::StopAll | TransportAction::HardStopAll | TransportAction::Panic => {
                self.halt_all(turn, idle);
            }
            TransportAction::ResetAll => {
                self.halt_all(turn, idle);
                self.passed = 0;
            }
            TransportAction::Batch { actions } => {
                actions.iter().for_each(|action| self.act(turn, action));
            }
            _ => {}
        }
    }
}

/// What a message asks for; the filler's, nothing.
fn action_of(msg: &Msg) -> Option<TransportAction> {
    Some(match msg {
        App(action) | Osc(action) => action.clone(),
        Note(PANIC) => TransportAction::Panic,
        Note(PAUSE_ALL) => TransportAction::PauseAll,
        Note(RESUME_ALL) => TransportAction::ResumeAll,
        Note(n) => start_of(u128::from(*n)),
        NoteOff => TransportAction::TriggerReleased {
            cue: id(HELD.into()),
        },
        Key => start_of(STOPS_3),
        Burst => return None,
    })
}

/// Rule 2: only these wait.
fn may_wait(action: &TransportAction) -> bool {
    match action {
        TransportAction::Start { cue, .. } => *cue != id(STOPS_3),
        action => matches!(
            action,
            TransportAction::GoFrom { .. }
                | TransportAction::StartList { .. }
                | TransportAction::Resume { .. }
                | TransportAction::ResumeAll
        ),
    }
}

/// The rules applied to `script` in the order in which the loop was `seen` to come to it. Of MIDI, it
/// carries out a turn's share as it arrives while none waits, and the same at each tick.
fn model(script: &[Msg], seen: &[Seen]) -> States {
    let mut model = Model::default();
    let mut line: VecDeque<(usize, Option<TransportAction>)> = VecDeque::new();
    let mut share = MIDI_EVENTS_PER_TURN;
    let mut done = BTreeSet::new();
    // What has not come out of the inbox yet; only the MIDI of it is looked at.
    let mut out = 0;
    for one in seen {
        let come = match one {
            Seen::Out(n) => {
                let from = out;
                out = out.max(*n);
                from..out
            }
            _ => 0..0,
        };
        let midi = |n: &usize| !matches!(script[*n], App(_) | Osc(_) | Key);
        for n in come.filter(midi) {
            let action = action_of(&script[n]);
            let copies = if action.is_some() {
                1
            } else {
                MIDI_EVENTS_PER_TURN
            };
            for _ in 0..copies {
                let now = Turn {
                    at: n + 1,
                    waited: false,
                };
                if line.is_empty() && share > 0 {
                    share -= 1;
                } else if action.as_ref().is_none_or(may_wait) {
                    line.push_back((n + 1, action.clone()));
                    continue;
                }
                action.iter().for_each(|action| model.act(now, action));
            }
        }
        match one {
            Seen::Answer(n) => {
                assert!(done.insert(*n), "answered once");
                let action = action_of(&script[*n]).unwrap();
                let waited = matches!(script[*n], Osc(_)) && may_wait(&action);
                model.act(Turn { at: n + 1, waited }, &action);
            }
            Seen::Out(_) => {}
            Seen::Block => model.now += 1,
            Seen::Tick(left) => {
                for (at, action) in line.drain(..line.len().min(MIDI_EVENTS_PER_TURN)) {
                    let turn = Turn { at, waited: true };
                    action.iter().for_each(|action| model.act(turn, action));
                }
                assert_eq!(line.len(), *left);
                share = MIDI_EVENTS_PER_TURN;
            }
        }
    }
    LASTING.map(|n| (n, model.state(n))).into()
}

/// A message of a script with pauses, or of one with a group and a list.
fn messages(pauses: bool) -> impl Strategy<Value = Msg> {
    let cues: &[u128] = match pauses {
        true => &[1, 2, 3, 4, STARTS_6, 6, STOPS_3, ALONE],
        false => &[
            1, 3, 4, STARTS_6, 6, STOPS_3, ALONE, GROUP, GROUP, 11, 12, 21, 22,
        ],
    };
    let cue = move || prop::sample::select(cues);
    let top = move || cue().prop_filter("on the list", |n| ![11, 12, 21, 22].contains(n));
    let held = TransportAction::TriggerReleased {
        cue: id(HELD.into()),
    };
    let batch = (cue(), cue()).prop_map(|(a, b)| TransportAction::Batch {
        actions: vec![stop_of(a), hard_stop_of(b)],
    });
    let common = prop_oneof![
        6 => cue().prop_map(start_of),
        3 => top().prop_map(go_of),
        3 => cue().prop_map(stop_of),
        1 => cue().prop_map(hard_stop_of),
        1 => cue().prop_map(|n| TransportAction::Reset { cue: id(n) }),
        1 => batch,
        1 => Just(held),
        1 => prop::sample::select(vec![
            TransportAction::StopAll,
            TransportAction::HardStopAll,
            TransportAction::ResetAll,
            TransportAction::Panic,
        ]),
    ];
    let own = match pauses {
        true => prop_oneof![
            3 => cue().prop_map(resume_of),
            1 => Just(TransportAction::ResumeAll),
            3 => cue().prop_map(pause_of),
            1 => Just(TransportAction::PauseAll),
        ]
        .boxed(),
        false => Just(list_start()).boxed(),
    };
    let action = prop_oneof![5 => common, 1 => own];
    let notes: &[u8] = match pauses {
        true => &[1, 2, 3, HELD, 7, 8, PANIC, PAUSE_ALL, RESUME_ALL],
        false => &[1, 3, HELD, 7, 8, 10, 10, 11, PANIC],
    };
    prop_oneof![
        5 => action.clone().prop_map(Osc),
        4 => action.prop_map(App),
        4 => prop::sample::select(notes).prop_map(Note),
        1 => Just(NoteOff),
        2 => Just(Burst),
        1 => Just(Key),
    ]
}

fn scripts() -> impl Strategy<Value = Vec<Msg>> {
    let script = |pauses| prop::collection::vec(messages(pauses), 1..30);
    prop_oneof![script(true), script(false)]
}

/// `OPENLAB_PROP_CASES` for a long sweep.
fn cases() -> u32 {
    let set = std::env::var("OPENLAB_PROP_CASES").ok();
    set.and_then(|v| v.parse().ok()).unwrap_or(400)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Starts and stops of every kind at random over the lines leave each cue as the rules say.
    #[test]
    fn random_messages_over_the_lines_end_as_the_rules_say(script in scripts()) {
        let (states, seen) = after(&[], &script);
        prop_assert_eq!(states, model(&script, &seen), "{:?}", seen);
    }
}
