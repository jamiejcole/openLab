// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Messages that arrive together leave the show as the same messages do one at a time, each with its
//! ticks before the next, at the same time: through the device loop, from the app, OSC and MIDI, with
//! edits and undo among them. But a stop of everything has its turn first ([`in_turns`]), and what waits
//! to start something is called off; and any other stop goes ahead of edits of cues that cannot change
//! what it stops, so the cues' states and the playhead end the same.

use std::time::Duration;

use crate::common::env;
use crate::show::*;
use crate::video_effects::{stage_id, text_cue};
use openlab_core::protocol::{ClientMessage, Request, RequestId, ServerMessage, TransportAction};
use openlab_core::{
    ByteMatch, CollabKey, CollabRights, Command, ContinueMode, Cue, CueId, CueKind, CueListId,
    CueProperty, CueState, FadeCueCurve, FadeCurve, FadeLevels, GroupMode, MidiCommand,
    MidiControl, MidiTrigger, NumberAssignment, OscControlAction, PictureLook, Position,
    SecondTrigger, Stage, TriggerChannel, Workspace, WorkspaceSetting,
};
use openlab_engine::control::guests::{
    GuestConfig, GuestDoor, GuestFeed, GuestLine, GuestOutput, JoinAnswer, JoinRequest,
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
    /// Given another name, from the app; and over OSC.
    Rename(u128),
    OscRename(u128),
    /// Another edit of cues, from the app.
    Edit(Box<Command>),
    /// The workspace takes no MIDI controls any more.
    Unmap,
    ShowMode(bool),
    /// Whether the guest, a person at another computer, may run the show.
    MayRun(bool),
    /// The guest's.
    Guest(TransportAction),
    Osc(TransportAction),
    Undo,
    Redo,
}
use Msg::{
    Delete, Do, Edit, Guest, MayRun, Note, NoteOff, Osc, OscRename, Redo, Rename, ShowMode, Undo,
    Unmap,
};

const GO: u8 = 100;
const PANIC: u8 = 101;
const NEXT: u8 = 102;
/// 1 is a sound that continues to 2; 3 a five second Fade that stops 1; 4 and 5 last; 6 is a Stop
/// cue aimed at 4; 10 is a group of 11 and 12; 20 is one of 21 and 22 that is entered, and goes on to
/// 30, before 31; 40 is a text on a stage; 41 starts and 42 stops another list, of the sound 51, which
/// continues to 52. The list's second trigger stops it.
const CUES: [u128; 19] = [
    1, 2, 3, 4, 5, 6, 10, 11, 12, 20, 21, 22, 30, 31, 40, 41, 42, 51, 52,
];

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

/// The list that 41 and 42 are aimed at.
fn other_list() -> CueListId {
    CueListId(uuid::Uuid::from_u128(0x11_0000))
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
    let aim = Some(other_list().as_target());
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
        text_cue(40, PictureLook::default()),
        cue(41, CueKind::Start { target: aim }),
        cue(42, CueKind::Stop { target: aim }),
    ]);
    let mut aimed_at = ws.cue_lists[0].clone();
    let mut sound = audio(51, file, 0);
    sound.continue_mode = ContinueMode::AutoContinue;
    (aimed_at.id, aimed_at.cues) = (other_list(), vec![sound, lasting(52)]);
    ws.cue_lists.push(aimed_at);
    ws.stages = vec![Stage::new(stage_id(), "Front", 640, 360)];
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
type Left = (Vec<(CueId, CueState)>, Option<Stands>);

/// Where a playhead stands.
#[derive(Debug, PartialEq)]
enum Stands {
    On(CueId),
    /// On a cue the script pasted, which has another id in every run: on the so manyth of its list.
    Place(usize),
}

fn stands(ws: &Workspace, cue: CueId) -> Stands {
    if (1..100).contains(&cue.0.as_u128()) {
        return Stands::On(cue);
    }
    let place = ws.cues().position(|c| c.id == cue);
    Stands::Place(place.unwrap())
}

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
    let (left, seen, _) = perceived(first, script, how, moves);
    (left, seen)
}

/// What reaches the audience in a block: its loudest sample, and the cues whose pictures are up.
type Block = (f32, Vec<CueId>);

/// [`play`], and the blocks from `script` on.
fn perceived(
    first: &[Msg],
    script: &[Msg],
    how: Sent,
    moves: bool,
) -> (Left, Vec<Seen>, Vec<Block>) {
    let ahead = first.len();
    let script = &[first, script].concat();
    let file = wav(&dc(48_000, 0.5));
    let ws = the_show(&file);
    let midi = VirtualMidi::with(&["Keys"], &[]);
    let mut config = config(&ws);
    config.midi = MidiConfig::Virtual(midi.clone());
    let (env, time) = (env(), ProbeTime::new());
    let guests = GuestConfig::new(time.clock());
    config.guests = Some(guests.clone());
    config.app_dirs = Some(env.dirs.clone());
    config.show_path = Some(env.show_path());
    let guest = || CollabKey::from_hash([1; 32]);
    let rights = |control| CollabRights {
        view: true,
        edit: false,
        control,
    };
    config.machine.admit_guest(guest(), "Desk").unwrap();
    config
        .machine
        .set_guest_rights(&guest(), rights(true))
        .unwrap();
    config.hushes = how != Unhushed;
    let (ctl, mut mixer) = openlab_audio::Mixer::new(mixer_config()).unwrap();
    let mut block = vec![0.0; BLOCK as usize * 2];
    let (inbox_tx, inbox) = crossbeam_channel::unbounded();
    let (out_tx, _out) = outbound_channel(OUTBOUND_CAPACITY);
    let offline = Backend::Offline;
    let control = Control::new(ws, ctl, offline, config, inbox_tx.clone(), out_tx).unwrap();
    let doc = control.doc_ids()[0];
    let (reply, mut replies) = reply_channel();
    let door = GuestDoor::new(&guests, inbox_tx.clone());
    let ask = |request| {
        let (message, reply) = (
            ClientMessage::Request {
                id: RequestId(0),
                request,
            },
            reply_channel().0,
        );
        inbox_tx
            .send(Inbox::Conn {
                doc: Some(doc),
                message,
                reply,
            })
            .unwrap();
    };
    // A guest joins before all else.
    ask(Request::SetSharing { on: true });
    let mut joins = door.join(JoinRequest {
        key: guest(),
        name: "Desk".into(),
        address: "192.0.2.1".into(),
        workspace: None,
    });
    let mut desk: Option<(GuestLine, GuestFeed)> = None;
    let send = |from: &Msg, desk: &Option<(GuestLine, GuestFeed)>| {
        let id = RequestId(1);
        let request = |request| ClientMessage::Request { id, request };
        let rename = |n: u128| ClientMessage::Command {
            id,
            command: Box::new(Command::SetCueProperty {
                id: self::id(n),
                property: CueProperty::Name {
                    value: "other".into(),
                },
            }),
            coalesce: None,
        };
        let over_osc = |message| {
            let reply = reply.clone();
            let osc = Inbox::Osc {
                doc,
                message,
                reply,
            };
            inbox_tx.send(osc).unwrap();
        };
        let message = match from {
            Guest(action) => {
                let (line, _) = desk.as_ref().unwrap();
                let action = action.clone();
                return line
                    .send(ClientMessage::Transport { id, action }, Some(0))
                    .unwrap();
            }
            Osc(action) => {
                return over_osc(ClientMessage::Transport {
                    id,
                    action: action.clone(),
                });
            }
            OscRename(n) => return over_osc(rename(*n)),
            Rename(n) => rename(*n),
            Edit(command) => ClientMessage::Command {
                id,
                command: command.clone(),
                coalesce: None,
            },
            ShowMode(on) => request(Request::SetShowMode { on: *on }),
            MayRun(may) => request(Request::SetGuestRights {
                key: guest(),
                rights: rights(*may).into(),
            }),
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
    let unanswered = |msg: &&Msg| matches!(msg, Note(_) | NoteOff(_));
    // Five messages a wake.
    let mut ms = 0;
    let clock = || {
        ms += 1;
        Duration::from_millis(ms)
    };
    let (mut sent, mut answered, mut quiet) = (None, 0, 0);
    let mut left = None;
    let mut seen = Vec::new();
    let mut blocks_seen = Vec::new();
    // Those before the script take as many as its files take to be read.
    let mut blocks = 0;
    runner::run_clocked(control, &inbox, clock, |c, _| {
        while let Ok(m) = replies.try_recv() {
            answered += usize::from(matches!(m, ServerMessage::Result { .. }));
        }
        if let Ok(JoinAnswer::Joined(line, feed)) = joins.try_recv() {
            desk = Some((line, feed));
        }
        while let Some(out) = desk.as_mut().and_then(|(_, feed)| feed.try_next()) {
            if let GuestOutput::Message(m) = out {
                answered += usize::from(matches!(*m, ServerMessage::Result { .. }));
            }
        }
        let ready = desk.is_some()
            && midi.input_open("Keys")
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
                c.engine()
                    .panic_end()
                    .and_then(|end| end.checked_sub(blocks * BLOCK))
                    .filter(|left| *left > 0),
            ));
        }
        if moves {
            // The disk is as fast in every run.
            c.wait_streams((blocks + 1) * BLOCK, Duration::from_secs(10));
            mixer.process(&mut block, BLOCK as usize);
            blocks += 1;
            if !seen.is_empty() {
                let loudest = block.iter().fold(0.0, |a: f32, x| a.max(x.abs()));
                blocks_seen.push((loudest, c.pictures_in_sight()));
            }
        }
        let Some(done) = sent else {
            sent = ready.then_some(0);
            return;
        };
        let due = script[..done].iter().filter(|m| !unanswered(m)).count();
        let idle = answered == due && !c.midi_input_waiting();
        quiet = if idle { quiet + 1 } else { 0 };
        // A panic's fade is over at the end.
        let rests = if done == script.len() && moves { 30 } else { 2 };
        if quiet < rests || left.is_some() {
            return;
        }
        quiet = 0;
        if done == script.len() {
            let playhead = c.engine().playhead(list_id());
            left = Some((cues, playhead.map(|cue| stands(ws, cue))));
            inbox_tx.send(Inbox::Shutdown).unwrap();
            return;
        }
        let end = match how {
            Together | Unhushed if done >= ahead => script.len(),
            _ => done + 1,
        };
        script[done..end].iter().for_each(|m| send(m, &desk));
        sent = Some(end);
    });
    (left.unwrap(), seen, blocks_seen)
}

/// The action of a message that is one.
fn action_of(msg: &Msg) -> Option<&TransportAction> {
    match msg {
        Do(action) | Osc(action) | Guest(action) => Some(action),
        _ => None,
    }
}

/// Whether `msg` stops everything in the show as it is before any of the script.
fn stops_all(msg: &Msg) -> bool {
    use TransportAction::{HardStopAll, Panic, ResetAll, StopAll};
    let stops = |action| matches!(action, &(Panic | StopAll | HardStopAll | ResetAll));
    matches!(msg, Note(PANIC)) || action_of(msg).is_some_and(stops)
}

/// Whether nothing is left to do of `msg` once everything was stopped, reset or not.
fn is_called_off(msg: &Msg, reset: bool) -> bool {
    use TransportAction::{PlayheadNext, Reset, SetPlayhead};
    match msg {
        Note(NEXT) => reset,
        Note(_) | NoteOff(_) => true,
        msg => action_of(msg).is_some_and(|action| match action {
            PlayheadNext { .. } | SetPlayhead { .. } => reset,
            Reset { .. } => false,
            _ => true,
        }),
    }
}

/// `script` in the order in which its messages have their turn when they come together: the stops of
/// everything, then the rest without what those behind it call off.
fn in_turns(script: &[Msg]) -> Vec<Msg> {
    let reset = |m: &Msg| matches!(action_of(m), Some(TransportAction::ResetAll));
    let stops = script.iter().filter(|m| stops_all(m));
    let rest = (script.iter().enumerate()).filter(|(at, msg)| {
        let mut behind = script[*at..].iter().filter(|m| stops_all(m));
        let last = behind.clone().next().is_some();
        !stops_all(msg) && !(last && is_called_off(msg, behind.any(reset)))
    });
    let mut line: Vec<Msg> = rest.map(|(_, msg)| msg.clone()).collect();
    let mut turns: Vec<Msg> = stops.cloned().collect();
    // A stop of cues goes ahead of inert edits, and calls off the starts of just those cues among them.
    while !line.is_empty() {
        let mut starts = Vec::new();
        let mut next = 0;
        for (at, msg) in line.iter().enumerate() {
            match action_of(msg) {
                None if is_inert(msg) => {}
                Some(TransportAction::Start { cue, .. }) => starts.push(*cue),
                Some(action)
                    if starts.is_empty() || starts.iter().all(|c| stopped(action).contains(c)) =>
                {
                    if only_stops(action) {
                        next = at;
                    }
                    break;
                }
                _ => break,
            }
        }
        turns.push(line.remove(next));
        if next > 0 {
            let mut ahead = next;
            line.retain(|msg| {
                let among = ahead > 0;
                ahead = ahead.saturating_sub(1);
                !(among && matches!(action_of(msg), Some(TransportAction::Start { .. })))
            });
        }
    }
    turns
}

/// The cues `action` stops for good, by name.
fn stopped(action: &TransportAction) -> Vec<CueId> {
    match action {
        TransportAction::Stop { cue, .. }
        | TransportAction::HardStop { cue }
        | TransportAction::PanicCue { cue } => vec![*cue],
        TransportAction::Batch { actions } => actions.iter().flat_map(stopped).collect(),
        _ => vec![],
    }
}

fn only_stops(action: &TransportAction) -> bool {
    match action {
        TransportAction::Batch { actions } => actions.iter().all(only_stops),
        TransportAction::Pause { .. } | TransportAction::PauseAll => true,
        action => !stopped(action).is_empty(),
    }
}

/// Of what [`edits`] makes, what no stop of a cue waits for.
fn is_inert(msg: &Msg) -> bool {
    fn inert(command: &Command) -> bool {
        match command {
            Command::Transaction { commands } => commands.iter().all(inert),
            Command::SetCueProperty { property, .. } | Command::BatchSet { property, .. } => {
                !matches!(
                    property,
                    CueProperty::PostWait { .. }
                        | CueProperty::Duration { .. }
                        | CueProperty::Kind { .. }
                        | CueProperty::GroupMode { .. }
                        | CueProperty::ContinueMode { .. }
                )
            }
            _ => false,
        }
    }
    match msg {
        Rename(_) | OscRename(_) => true,
        Edit(command) => inert(command),
        _ => false,
    }
}

#[track_caller]
fn assert_same(script: &[Msg]) -> Left {
    let left = after(script, Together);
    assert_eq!(left, after(&in_turns(script), OneByOne), "{script:?}");
    left
}

/// Each case as one after another leaves it, but for what a stop of everything calls off.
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
        (1, vec![go(), Note(PANIC)]),
        (1, vec![go(), go(), stop_all()]),
        (3, vec![stop_all(), go()]),
        (2, vec![next(), go(), stop_all()]),
        (3, vec![next(), Note(NEXT), reset(), go()]),
    ] {
        assert_eq!(
            assert_same(&script).1,
            Some(Stands::On(id(end))),
            "{script:?}"
        );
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
    // A cue aimed at a list starts and stops what is in it, before and after a stop of everything.
    let left = assert_same(&[start(41), stop_all()]);
    assert_eq!((state(&left, 51), state(&left, 52)), (idle, idle));
    let left = assert_same(&[stop_all(), start(41)]);
    assert_eq!((state(&left, 51), state(&left, 52)), (runs, runs));
    let left = assert_same(&[start(41), start(42)]);
    assert_eq!((state(&left, 51), state(&left, 52)), (idle, idle));
}

/// A stop of everything, wherever it comes from, is carried out in the next turn of the loop, whatever
/// waits before it: a GO or a start behind edits never sounds and moves no playhead, and a GO sent
/// after the stop plays.
#[test]
fn a_stop_of_everything_passes_all_that_waits_and_calls_off_the_starts() {
    let actions = [
        TransportAction::Panic,
        TransportAction::StopAll,
        TransportAction::HardStopAll,
        TransportAction::ResetAll,
    ];
    let mut stops: Vec<Msg> = actions.iter().cloned().map(Do).collect();
    stops.extend(actions.iter().cloned().map(Osc));
    stops.extend(actions[..3].iter().cloned().map(Guest));
    stops.push(Note(PANIC));
    let edits = vec![Rename(5); 500];
    // From another list, so that a sound that was not called off would be heard.
    let before = [
        go(),
        start(41),
        start_list(),
        Note(1),
        Undo,
        Edit(Box::new(move_of(31))),
    ];
    for stop in stops {
        let fades = matches!(stop, Note(_)) || action_of(&stop) == Some(&actions[0]);
        let waiting = [&edits[..], &before, std::slice::from_ref(&stop)].concat();
        let (left, levels) = heard(&[start(1), start(51)], &waiting);
        assert!(levels[0] > 0.9, "{stop:?} {levels:?}");
        let quieter = levels.windows(2).position(|w| w[1] < w[0]).unwrap();
        assert!(quieter < 3, "{stop:?} {quieter}");
        let rises = levels.windows(2).position(|w| w[1] > w[0] + 1e-6);
        assert_eq!(rises, None, "{stop:?} {levels:?}");
        assert!(fades || levels[4..].iter().all(|x| *x == 0.0), "{stop:?}");
        assert!(left.0.iter().all(|c| c.1 == CueState::Idle), "{left:?}");
        assert_eq!(left.1, Some(Stands::On(id(1))), "{stop:?}");
        let (left, levels) = heard(&[start(51)], &[&waiting[..], &[go()]].concat());
        assert!(*levels.last().unwrap() > 0.4, "{stop:?} {levels:?}");
        assert!(left.0.contains(&(id(1), CueState::Running)), "{stop:?}");
    }
}

/// Moves cue `n` to the end of its list: no stop but one of everything passes it.
fn move_of(n: u128) -> Command {
    let id = id(n);
    Command::MoveCue { id, index: 8 }
}

fn heard(first: &[Msg], script: &[Msg]) -> (Left, Vec<f32>) {
    let (left, _, blocks) = perceived(first, script, Together, true);
    (left, blocks.into_iter().map(|b| b.0).collect())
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
    ];
    for stop_all in &stops {
        for touch in [
            vec![],
            vec![pause(1), next(), resume(1)],
            vec![seek(0.1), next(), pause(1), resume(1)],
            vec![fade.clone(), seek(0.2), Delete(2), Undo],
        ] {
            let (left, levels) = heard(&first, &script(&touch, stop_all));
            let fades = matches!(stop_all, Do(TransportAction::Panic));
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
        // Started anew: called off.
        let touch = [stop(1), start(1)];
        let (_, levels) = heard(&first, &script(&touch, stop_all));
        let rises = levels.windows(2).position(|w| w[1] > w[0] + 1e-6);
        assert_eq!(rises, None, "{stop_all:?} {levels:?}");
    }
    // An audition's too.
    let audition = Do(TransportAction::Start {
        cue: id(1),
        audition: true,
    });
    let (_, levels) = heard(&[audition], &script(&[], &stops[0]));
    assert!(
        levels[0] > 0.4 && levels[4..].iter().all(|x| *x == 0.0),
        "{levels:?}"
    );
    // The second Escape in line cuts.
    let two = [&backlog(1000)[..], &[stops[3].clone(), stops[3].clone()]].concat();
    let (_, levels) = heard(&first, &two);
    assert!(levels[4..].iter().all(|x| *x == 0.0), "{levels:?}");
}

/// A stop goes by what is allowed as it is carried out: what waits before it and would refuse it has not
/// happened yet, and one refused already stops nothing and calls nothing off.
#[test]
fn a_stop_of_everything_is_allowed_by_the_show_as_it_is() {
    let first = [start(1), start(4)];
    let stop_all = || Guest(TransportAction::StopAll);
    for (refusal, stop) in [
        (Unmap, Note(PANIC)),
        (ShowMode(true), stop_all()),
        (MayRun(false), stop_all()),
    ] {
        let (left, _) = heard(&first, &[refusal.clone(), stop.clone()]);
        assert!(left.0.iter().all(|c| c.1 == CueState::Idle), "{refusal:?}");
        let first = [&first[..], std::slice::from_ref(&refusal)].concat();
        let (left, levels) = heard(&first, &[start(5), stop]);
        for n in [1, 4, 5] {
            assert!(left.0.contains(&(id(n), CueState::Running)), "{refusal:?}");
        }
        assert!(levels.iter().all(|x| *x == 0.5), "{refusal:?} {levels:?}");
    }
}

/// A stop of a cue, or a pause, waits for no edit that cannot change what it stops, whoever sent it; it
/// waits for anything else.
#[test]
fn a_stop_goes_ahead_of_edits_that_do_not_change_what_it_stops() {
    let osc_stop = Osc(TransportAction::Stop {
        cue: id(1),
        fade_out: None,
    });
    let osc = |action| Osc(action);
    let edits = |edit: Msg| vec![edit; 500];
    let silent_from = |script: Vec<Msg>| {
        let (_, levels) = heard(&[start(1)], &script);
        levels.iter().position(|x| *x < 0.4).unwrap()
    };
    let behind = |mut before: Vec<Msg>, stop: &Msg| {
        before.push(stop.clone());
        silent_from(before)
    };
    let others = [
        osc_stop.clone(),
        stop(1),
        osc(TransportAction::PauseAll),
        Guest(TransportAction::PauseAll),
    ];
    // Five messages a wake, so in its turn it comes some 100 blocks on.
    for stop in &others {
        let at = behind(edits(Rename(4)), stop);
        assert!(at < 10, "{stop:?} {at}");
        let at = behind(edits(OscRename(4)), stop);
        assert!(at < 10, "{stop:?} {at}");
    }
    // So does one of a sound that an auditioned Start aimed at a list started there.
    let audition = Do(TransportAction::Start {
        cue: id(41),
        audition: true,
    });
    let stop = osc(TransportAction::HardStop { cue: id(51) });
    let (_, levels) = heard(&[audition], &[edits(Rename(4)), vec![stop]].concat());
    assert!(levels[0] > 0.4, "it sounds: {levels:?}");
    let at = levels.iter().position(|x| *x < 0.4).unwrap();
    assert!(at < 10, "auditioned: {at}");
    // The start of the cue itself is called off, and only that: a GO or another start has its turn.
    let again = [edits(Rename(4)), vec![start(1)], edits(Rename(4))].concat();
    let script = [again, vec![osc_stop.clone(), start(4)]].concat();
    let (left, levels) = heard(&[start(1)], &script);
    assert!(levels[10..].iter().all(|x| *x == 0.0), "{levels:?}");
    assert!(left.0.contains(&(id(4), CueState::Running)), "{left:?}");
    for before in [next(), Undo, resume(4), start(4), go()] {
        let last = before.clone();
        let at = behind([edits(Rename(4)), vec![before]].concat(), &osc_stop);
        assert!((90..115).contains(&at), "{last:?} {at}");
    }
    // Moved into a group, or out of it, before the group is stopped: the stop reaches it, or not.
    let to = |parent| Position {
        list: list_id(),
        parent,
        index: 0,
    };
    let moves = |parent| {
        Edit(Box::new(Command::ReparentCue {
            id: id(1),
            to: to(parent),
        }))
    };
    for stop in [
        TransportAction::HardStop { cue: id(10) },
        TransportAction::Stop {
            cue: id(10),
            fade_out: None,
        },
        TransportAction::Pause { cue: id(10) },
    ] {
        let script = [moves(Some(id(10))), Osc(stop.clone())];
        let (left, _) = heard(&[start(1)], &script);
        assert!(!left.0.contains(&(id(1), CueState::Running)), "{stop:?}");
        assert_same(&[start(1), moves(Some(id(10))), Osc(stop.clone())]);
        let out = [
            start(1),
            moves(Some(id(10))),
            moves(None),
            Osc(stop.clone()),
        ];
        let left = assert_same(&out);
        assert!(
            left.0.contains(&(id(1), CueState::Running)),
            "{stop:?} {left:?} {levels:?}"
        );
        let before = [edits(Rename(4)), vec![moves(Some(id(10)))]].concat();
        let at = behind(before, &Osc(stop));
        assert!((90..115).contains(&at), "{at}");
    }
    // It passes no stop: the second Escape cuts what the first fades, and each has one answer.
    let fade = [
        edits(Rename(4)),
        vec![Note(PANIC), osc(TransportAction::Panic)],
    ]
    .concat();
    let (_, levels) = heard(&[start(1)], &fade);
    assert!(levels[10..].iter().all(|x| *x == 0.0), "{levels:?}");
}

fn stop_of(kind: u8, cue: CueId) -> TransportAction {
    match kind {
        0 | 1 => TransportAction::HardStop { cue },
        2 => TransportAction::Pause { cue },
        3 => TransportAction::PanicCue { cue },
        _ => TransportAction::Batch {
            actions: vec![TransportAction::HardStop { cue }],
        },
    }
}

/// Every stop that may go ahead of the app's edits.
fn others_stop() -> impl Strategy<Value = Msg> {
    let all = || {
        prop::sample::select(vec![
            TransportAction::Panic,
            TransportAction::StopAll,
            TransportAction::HardStopAll,
            TransportAction::PauseAll,
        ])
    };
    let named = prop::sample::select(vec![4, 10, 10, 10, 11, 20, 20, 21, 50]);
    prop_oneof![
        8 => (0..5u8, named).prop_map(|(kind, n)| Osc(stop_of(kind, id(n)))),
        2 => all().prop_map(Osc),
        1 => all().prop_map(Guest),
        1 => Just(Note(PANIC)),
    ]
}

/// Every command that edits cues: any of them may be waiting before a stop.
fn edits() -> impl Strategy<Value = Command> {
    let cue = || prop::sample::select(&CUES[..]).prop_map(id);
    let at = || {
        let parent = prop::sample::select(vec![None, Some(id(10)), Some(id(20)), Some(id(50))]);
        (parent, 0..3usize).prop_map(|(parent, index)| Position {
            list: list_id(),
            parent,
            index,
        })
    };
    let added = || {
        let kinds = vec![
            CueKind::Wait { duration: 9000.0 },
            CueKind::Memo,
            CueKind::Group {
                mode: GroupMode::Timeline,
                children: vec![],
            },
        ];
        (50..54u128, prop::sample::select(kinds), any::<bool>()).prop_map(|(n, kind, noted)| {
            let mut c = self::cue(n, kind);
            // The note that is also the panic's.
            c.triggers.midi = MidiTrigger {
                enabled: noted,
                command: MidiCommand::NoteOn,
                channel: TriggerChannel::Any,
                byte1: ByteMatch::Is(PANIC),
                byte2: ByteMatch::Any,
            };
            c
        })
    };
    let levels = |c: Cue| serde_json::to_value(c.kind).unwrap()["levels"].clone();
    let mut quieter = levels(audio(1, std::path::Path::new("none.wav"), 0));
    quieter["master_db"] = (-6.0).into();
    let quieter = serde_json::Map::from_iter([("levels".to_owned(), quieter)]);
    let property = move || {
        prop_oneof![
            any::<bool>().prop_map(|value| CueProperty::Armed { value }),
            any::<bool>().prop_map(|value| CueProperty::SkipIfDisarmed { value }),
            any::<bool>().prop_map(|value| CueProperty::AutoLoad { value }),
            any::<bool>().prop_map(|value| CueProperty::SecondTriggerOnRelease { value }),
            (0..2u8).prop_map(|s| CueProperty::PreWait {
                value: f64::from(s)
            }),
            // Of a Wait, its duration: one that runs is over at once.
            (0..2u8).prop_map(|s| CueProperty::PostWait {
                value: f64::from(s)
            }),
            Just(CueProperty::Duration { value: 0.0 }),
            Just(CueProperty::KindFields {
                value: quieter.clone()
            }),
            Just(CueProperty::Kind {
                value: CueKind::Memo
            }),
            Just(CueProperty::Kind {
                value: CueKind::Wait { duration: 0.0 }
            }),
            Just(CueProperty::GroupMode {
                value: GroupMode::StartFirstAndEnter
            }),
            prop::sample::select(vec![
                ContinueMode::DoNotContinue,
                ContinueMode::AutoContinue,
                ContinueMode::AutoFollow,
            ])
            .prop_map(|value| CueProperty::ContinueMode { value }),
            prop::sample::select(vec![
                SecondTrigger::Nothing,
                SecondTrigger::Stop,
                SecondTrigger::HardStopAndRestart,
            ])
            .prop_map(|value| CueProperty::SecondTrigger { value }),
            Just(CueProperty::DuckOthers {
                value: openlab_core::DuckOthers {
                    enabled: true,
                    ..Default::default()
                }
            }),
            Just(CueProperty::FadeAndStopOthers {
                value: openlab_core::FadeAndStopOthers {
                    enabled: true,
                    ..Default::default()
                }
            }),
        ]
    };
    let one = prop_oneof![
        2 => (at(), added()).prop_map(|(at, cue)| Command::AddCue { at, cue, auto_number: true }),
        1 => (at(), added()).prop_map(|(at, cue)| Command::Paste { at, cues: vec![cue] }),
        1 => (at(), added()).prop_map(|(at, cue)| Command::PasteClipboard {
            at,
            cues: vec![cue],
            source_dir: None,
        }),
        2 => cue().prop_map(|id| Command::RemoveCue { id }),
        2 => (cue(), 0..8usize).prop_map(|(id, index)| Command::MoveCue { id, index }),
        6 => (cue(), at()).prop_map(|(id, to)| Command::ReparentCue { id, to }),
        6 => (cue(), property()).prop_map(|(id, property)| Command::SetCueProperty { id, property }),
        2 => (cue(), cue(), property()).prop_map(|(a, b, property)| Command::BatchSet {
            ids: vec![a, b],
            property,
        }),
        1 => (cue(), 1..5u8).prop_map(|(id, n)| Command::SetCueNumbers {
            numbers: vec![NumberAssignment { id, number: Some(n.to_string()) }],
        }),
        1 => cue().prop_map(|id| Command::Renumber {
            ids: vec![id],
            start: 7.0,
            increment: 1.0,
            prefix: String::new(),
            suffix: String::new(),
        }),
    ];
    prop_oneof![
        4 => one.clone(),
        1 => prop::collection::vec(one, 1..4).prop_map(|commands| Command::Transaction { commands }),
    ]
}

fn messages() -> impl Strategy<Value = Msg> {
    let cue = || prop::sample::select(&CUES[..]);
    prop_oneof![
        5 => cue().prop_map(start),
        3 => prop::sample::select(vec![1, 40]).prop_map(start),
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
        3 => cue().prop_map(Delete),
        3 => cue().prop_map(Rename),
        2 => cue().prop_map(OscRename),
        1 => cue().prop_map(|n| Osc(TransportAction::Stop { cue: id(n), fade_out: None })),
        3 => (0..5u8, prop::sample::select(vec![4, 10, 11, 20, 21])).prop_map(|(kind, n)| Osc(stop_of(kind, id(n)))),
        12 => edits().prop_map(|command| Edit(Box::new(command))),
        2 => prop::sample::select(vec![
            TransportAction::Panic,
            TransportAction::HardStopAll,
            TransportAction::PauseAll,
            TransportAction::ResetAll,
        ]).prop_map(Osc),
        2 => Just(Undo),
        1 => Just(Redo),
        1 => Just(Unmap),
        1 => any::<bool>().prop_map(ShowMode),
        1 => any::<bool>().prop_map(MayRun),
        2 => prop::sample::select(vec![TransportAction::Panic, TransportAction::StopAll]).prop_map(Guest),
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

    /// Cues run, the app edits cues and somebody else stops: what is stopped is what would be with each
    /// message in its turn.
    #[test]
    fn a_stop_that_goes_ahead_stops_what_it_would_in_its_turn(
        first in prop::collection::vec(prop::sample::select(&CUES[..]).prop_map(start), 1..5),
        blocks in prop::collection::vec(
            (prop::collection::vec(edits(), 1..4), others_stop()),
            1..4,
        ),
    ) {
        let script: Vec<Msg> = (blocks.into_iter())
            .flat_map(|(edits, stop)| {
                let edits = edits.into_iter().map(|command| Edit(Box::new(command)));
                edits.chain([stop]).collect::<Vec<_>>()
            })
            .collect();
        let left = |script: &[Msg], how| play(&first, script, how, false).0;
        prop_assert_eq!(left(&script, Together), left(&in_turns(&script), OneByOne));
    }

    #[test]
    fn messages_together_leave_the_show_as_one_at_a_time(
        script in prop::collection::vec(messages(), 1..25)
    ) {
        prop_assert_eq!(after(&script, Together), after(&in_turns(&script), OneByOne));
        // Each tick finds the show as it would without a hush. Nothing is louder or longer in sight for
        // it, and once the stops are over all is as loud and in sight as without.
        let first = [start(1), start(40)];
        let run = |how| perceived(&first, &script, how, true);
        let ((left, seen, hushed), (plain_left, plain_seen, plain)) = (run(Together), run(Unhushed));
        prop_assert_eq!((left, seen), (plain_left, plain_seen));
        prop_assert_eq!(hushed.last(), plain.last());
        prop_assert_eq!(hushed.len(), plain.len());
        for (k, ((loud, up), (most, all))) in hushed.iter().zip(&plain).enumerate() {
            prop_assert!(*loud <= most + 1e-6, "block {}: {} over {}", k, loud, most);
            prop_assert!(up.iter().all(|cue| all.contains(cue)), "block {}: {:?}", k, up);
        }
    }
}
