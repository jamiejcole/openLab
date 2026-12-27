// SPDX-License-Identifier: GPL-3.0-or-later

use openlab_core::protocol::{ClientMessage, ServerMessage, decode_client};
use openlab_core::{Command, CueProperty, SecondTrigger};

use super::super::testing::{id, list, memo, show};
use super::super::wire::{PART_BYTES, Parts};
use super::*;
use crate::control::{ReplyRx, reply_channel};

/// The outbox of a show with cues 1 to 9 in it, 9 one whose release starts it again, and a
/// window that asks.
struct Rig {
    outbox: Outbox,
    show: Workspace,
    index: CueIndex,
    now: Instant,
    to: ReplyTx,
    answers: ReplyRx,
    /// What the show computer has of each stream.
    ordered: Parts,
    urgent: Parts,
}

fn rig() -> Rig {
    let mut show = show((1..=9).map(memo).collect());
    let again = &mut show.cue_lists[0].cues[8];
    again.second_trigger = SecondTrigger::HardStopAndRestart;
    again.second_trigger_on_release = true;
    let (to, answers) = reply_channel();
    Rig {
        outbox: Outbox::default(),
        index: CueIndex::build(&show),
        show,
        now: Instant::now(),
        to,
        answers,
        ordered: Parts::of_guest(),
        urgent: Parts::of_guest(),
    }
}

impl Rig {
    fn ask(&mut self, n: u64, make: impl FnOnce(RequestId) -> ClientMessage) {
        let asked = Asked {
            id: RequestId(n),
            to: self.to.clone(),
        };
        let show = (&self.show, &self.index);
        self.outbox.ask(make(RequestId(n)), asked, self.now, show);
    }

    fn transport(&mut self, n: u64, action: TransportAction) {
        self.ask(n, |id| ClientMessage::Transport { id, action });
    }

    fn notes(&mut self, n: u64, length: usize) {
        let property = CueProperty::Notes {
            value: "x".repeat(length),
            runs: Vec::new(),
        };
        let command = Box::new(Command::SetCueProperty {
            id: id(1),
            property,
        });
        self.ask(n, |id| ClientMessage::Command {
            id,
            command,
            coalesce: None,
        });
    }

    fn request(&mut self, n: u64, request: Request) {
        self.ask(n, |id| ClientMessage::Request { id, request });
    }

    /// The next part goes out; the message it completes there.
    fn part(&mut self) -> Option<Option<ClientMessage>> {
        let Some(FromGuest::Part {
            stream, end, bytes, ..
        }) = self.outbox.next_part(|_| Some(7))
        else {
            return None;
        };
        let parts = match stream {
            Stream::Ordered => &mut self.ordered,
            Stream::Urgent => &mut self.urgent,
        };
        let whole = parts.add(end, &bytes).unwrap();
        Some(whole.map(|text| decode_client(&text).unwrap()))
    }

    /// Everything that may go out now, as the show computer gets it.
    fn arrives(&mut self) -> Vec<ClientMessage> {
        std::iter::from_fn(|| self.part()).flatten().collect()
    }

    fn actions(&mut self) -> Vec<TransportAction> {
        (self.arrives().into_iter())
            .filter_map(|m| match m {
                ClientMessage::Transport { action, .. } => Some(action),
                _ => None,
            })
            .collect()
    }

    /// Who was answered since, and how.
    fn told(&mut self) -> Vec<(u64, Result<(), ErrorCode>)> {
        std::iter::from_fn(|| self.answers.try_recv().ok())
            .map(|m| match m {
                ServerMessage::Result {
                    id,
                    outcome: Outcome::Ok(_),
                } => (id.0, Ok(())),
                ServerMessage::Result {
                    id,
                    outcome: Outcome::Error(e),
                } => (id.0, Err(e.code)),
                other => panic!("{other:?}"),
            })
            .collect()
    }
}

/// The show computer says yes to a message; how many hear of it.
fn asked_for(r: &mut Rig, ticket: RequestId) -> usize {
    let yes = Outcome::Ok(Default::default());
    r.outbox.answered(ticket, &yes, 10);
    r.told().iter().filter(|(_, was)| was.is_ok()).count()
}

fn go() -> TransportAction {
    TransportAction::Go {
        list: list(),
        audition: false,
    }
}

fn start(n: u128) -> TransportAction {
    TransportAction::Start {
        cue: id(n),
        audition: false,
    }
}

fn stop(n: u128) -> TransportAction {
    TransportAction::HardStop { cue: id(n) }
}

const OFF: Result<(), ErrorCode> = Err(ErrorCode::CommandRefused);

/// A panic goes between the parts of a long edit, ahead of everything that waits. It calls off
/// every start that is not on the wire whole, one of which half is there already included, and no
/// edit.
#[test]
fn a_panic_overtakes_everything_that_waits_here() {
    let mut r = rig();
    r.notes(1, 3 * PART_BYTES);
    assert_eq!(r.part(), Some(None), "half an edit is there");
    r.transport(2, go());
    r.transport(3, stop(5));
    r.notes(4, 1);
    r.transport(5, start(3));
    r.request(6, Request::Save);
    r.transport(7, TransportAction::PANIC);
    assert_eq!(r.told(), [(2, OFF), (5, OFF)]);
    let arrived = r.arrives();
    let kinds: Vec<_> = arrived.iter().map(ClientMessage::type_name).collect();
    assert_eq!(
        kinds,
        ["transport", "transport", "command", "command", "request"]
    );
    assert!(matches!(
        &arrived[0],
        ClientMessage::Transport {
            action: TransportAction::PANIC,
            ..
        }
    ));

    // Many starts at once, half sent.
    let actions: Vec<_> = (1..=300).map(start).collect();
    r.transport(8, TransportAction::Batch { actions });
    assert_eq!(r.part(), Some(None));
    r.transport(9, TransportAction::PANIC);
    assert_eq!(r.told(), [(8, OFF)]);
    r.transport(10, start(1));
    assert_eq!(r.actions(), [TransportAction::PANIC, start(1)]);
}

/// The rule for a stop of one cue is the show computer's own: the start it is meant for never
/// arrives after it, and a GO is made first if no edit is ahead of it.
#[test]
fn a_stop_never_arrives_before_a_start_it_is_meant_for() {
    let mut r = rig();
    r.transport(1, start(1));
    r.transport(2, go());
    r.transport(3, start(2));
    r.transport(4, stop(1));
    assert_eq!(r.told(), [(1, OFF)]);
    assert_eq!(r.actions(), [go(), stop(1), start(2)]);

    // Behind an edit nobody knows what a GO will start.
    r.notes(5, 1);
    r.transport(6, go());
    r.transport(7, stop(1));
    assert_eq!(r.told(), [(6, OFF)]);
    assert_eq!(r.actions(), [stop(1)]);

    // A GO that goes ahead of one stop is still before the next, and a panic calls it off.
    r.transport(8, go());
    r.transport(9, stop(1));
    r.transport(10, stop(2));
    r.transport(11, TransportAction::PANIC);
    assert_eq!(r.told(), [(8, OFF)]);
    assert_eq!(r.actions(), [TransportAction::PANIC, stop(1), stop(2)]);

    // Letting go of this cue starts it again: no stop.
    let release = TransportAction::TriggerReleased { cue: id(9) };
    r.transport(12, start(4));
    r.transport(13, release.clone());
    assert_eq!(r.actions(), [start(4), release]);
    assert_eq!(r.told(), []);
}

/// A batch whose starts a stop calls off still stops and pauses what it names, once and in its place:
/// before what was asked for after it. Whoever asked is told so once the show computer did it.
#[test]
fn the_stops_of_a_batch_called_off_are_still_sent() {
    let mut r = rig();
    let batch = |actions: &[TransportAction]| TransportAction::Batch {
        actions: actions.to_vec(),
    };
    let pause = |n| TransportAction::Pause { cue: id(n) };
    let resume = |n| TransportAction::Resume { cue: id(n) };
    let tickets = |arrived: &[ClientMessage]| -> Vec<_> {
        (arrived.iter())
            .filter_map(ClientMessage::request_id)
            .collect()
    };
    let yes = Outcome::Ok(Default::default());
    r.transport(1, batch(&[pause(1), resume(2)]));
    r.transport(2, start(1));
    r.transport(3, stop(2));
    assert_eq!(r.told(), [], "it is not done yet");
    let arrived = r.arrives();
    let actions: Vec<_> = (arrived.iter())
        .map(|m| match m {
            ClientMessage::Transport { action, .. } => action.clone(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(actions, [stop(2), batch(&[pause(1)]), start(1)]);
    for ticket in tickets(&arrived) {
        r.outbox.answered(ticket, &yes, 10);
    }
    assert_eq!(r.told(), [(3, Ok(())), (1, OFF), (2, Ok(()))]);

    // One half sent is taken back, and what is left of it goes instead. What the show computer
    // refuses of it is refused so.
    let mut many: Vec<_> = (10..=400).map(start).collect();
    many.extend([pause(1), resume(2)]);
    r.transport(4, batch(&many));
    assert_eq!(r.part(), Some(None));
    r.transport(5, go());
    r.transport(6, stop(2));
    let arrived = r.arrives();
    let kept = ClientMessage::Transport {
        id: tickets(&arrived)[0],
        action: batch(&[pause(1)]),
    };
    assert_eq!((arrived.len(), &arrived[0]), (3, &kept));
    let refusal = ErrorBody::new(ErrorCode::NeedsControl, "no");
    let refused = Outcome::Error(refusal);
    r.outbox.answered(tickets(&arrived)[0], &refused, 10);
    assert_eq!(r.told(), [(4, Err(ErrorCode::NeedsControl))]);

    // What is only paused is still stopped by one. After a stop of everything nothing is left.
    r.transport(7, batch(&[stop(1), start(2)]));
    r.transport(8, TransportAction::PauseAll);
    assert_eq!(r.actions(), [TransportAction::PauseAll, batch(&[stop(1)])]);
    r.notes(9, 1);
    r.transport(10, batch(&[stop(1), start(2)]));
    r.transport(11, stop(2));
    r.transport(12, TransportAction::PANIC);
    assert_eq!(r.told(), [(10, OFF)]);
    assert_eq!(r.actions(), [TransportAction::PANIC, stop(2)]);
}

/// Panics that wait are two at most, as more do nothing, and whoever asked for one more learns
/// what became of those.
#[test]
fn many_panics_are_two_and_none_is_refused() {
    let mut r = rig();
    for n in 1..=100 {
        let over = (n % 3 != 0).then_some((n % 3) as f64);
        r.transport(n, TransportAction::Panic { over });
        r.transport(n + 100, stop(1));
    }
    // Those past what is kept are told at once that nobody will tell them.
    let told = r.told();
    let (panics, stops): (Vec<_>, _) = told.iter().partition(|(n, _)| *n <= 100);
    assert!(stops.iter().all(|(n, was)| *n > 100 + 62 && *was == OFF));
    let unknown = Err(ErrorCode::OutcomeUnknown);
    assert!(panics.iter().all(|(_, was)| *was == unknown));
    let refused = panics.len();
    let arrived = r.arrives();
    let panics: Vec<_> = (arrived.iter())
        .filter_map(|m| match m {
            ClientMessage::Transport {
                id,
                action: TransportAction::Panic { .. },
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(panics.len(), 2);
    let asked: usize = panics.iter().map(|id| asked_for(&mut r, *id)).sum();
    assert_eq!((asked, refused), (65, 35));
}

/// The show computer is sent no more than it takes, in the order asked for; a save waits for the
/// edits before it and holds nothing up. Past what may wait here one more is refused at once.
#[test]
fn edits_wait_for_room_and_the_queues_are_bounded() {
    let mut r = rig();
    for n in 1..=9 {
        r.notes(n, 1);
    }
    r.request(10, Request::Save);
    r.transport(11, start(1));
    let sent: Vec<_> = r
        .arrives()
        .iter()
        .filter_map(ClientMessage::request_id)
        .collect();
    assert_eq!(sent.len(), 8, "a GO never overtakes the edit before it");
    assert_eq!(asked_for(&mut r, sent[0]), 1);
    assert_eq!(asked_for(&mut r, sent[0]), 0, "answered once");
    let next: Vec<_> = r.arrives().iter().map(ClientMessage::type_name).collect();
    assert_eq!(next, ["command", "transport"]);
    asked_for(&mut r, sent[1]);
    assert_eq!(r.arrives().len(), 1, "the save");

    for n in 20..20 + MAX_WAITING as u64 {
        r.notes(n, 1);
    }
    assert_eq!(r.told(), []);
    r.notes(200, 1);
    r.transport(201, go());
    assert_eq!(r.told(), [(200, OFF), (201, OFF)]);
    let mut r = rig();
    for n in 0..12 {
        r.notes(n, 900_000);
    }
    assert!(r.outbox.bytes <= MAX_WAITING_BYTES);
    assert_eq!(r.told().len(), 3);
}

/// Effects that could not be read whole are refused here, alone and in a transaction, in the show
/// computer's words: sent on, they would look whole there and take the place of the cue's own. A
/// kind's fields go as they were written, so the show computer judges those itself.
#[test]
fn an_edit_with_damaged_effects_never_leaves() {
    let mut r = rig();
    let edit = |property: &str| {
        format!(
            r#"{{"type":"set_cue_property","id":"{}","property":{property}}}"#,
            id(1).0
        )
    };
    let effects = r#"[{"id":"00000000-0000-0000-0000-000000000001","kind":"eq","params":3}]"#;
    let alone = edit(&format!(r#"{{"type":"effects","value":{effects}}}"#));
    let batch = format!(r#"{{"type":"transaction","commands":[{alone}]}}"#);
    let fields = edit(&format!(
        r#"{{"type":"kind_fields","value":{{"effects":{effects}}}}}"#
    ));
    for (n, command) in (1..).zip([alone, batch, fields]) {
        let text = format!(r#"{{"type":"command","id":{n},"command":{command}}}"#);
        let message = decode_client(&text).unwrap();
        r.ask(n, |_| message);
    }
    for n in [1, 2] {
        let Ok(ServerMessage::Result { id, outcome }) = r.answers.try_recv() else {
            panic!("no answer to {n}");
        };
        let Outcome::Error(e) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!((id, e.code), (RequestId(n), ErrorCode::CommandRefused));
        assert!(e.message.contains("its effects are not valid"), "{e:?}");
    }
    let sent = r.arrives();
    let [ClientMessage::Command { command, .. }] = &sent[..] else {
        panic!("{sent:?}");
    };
    let Command::SetCueProperty {
        property: CueProperty::KindFields { value },
        ..
    } = command.as_ref()
    else {
        panic!("{command:?}");
    };
    assert_eq!(value["effects"][0]["params"], 3, "as it was written");
}

/// An OSC argument past what an `f32` holds would reach the show computer as `null`: refused here,
/// and the link goes on. The largest one that fits goes through as it is.
#[test]
fn an_edit_with_a_number_that_is_not_finite_never_leaves() {
    let mut r = rig();
    let edit = |value: String| {
        let text = format!(
            r#"{{"type":"command","id":1,"command":{{"type":"set_cue_property","id":"{}","property":{{"type":"args","value":[{{"type":"float","value":{value}}}]}}}}}}"#,
            id(1).0
        );
        decode_client(&text).unwrap()
    };
    let largest = edit(f32::MAX.to_string());
    r.ask(1, |_| edit("1e39".into()));
    r.ask(2, |_| largest.clone());
    assert_eq!(r.told(), [(1, Err(ErrorCode::CommandRefused))]);
    let sent = r.arrives();
    let ([ClientMessage::Command { command, .. }], ClientMessage::Command { command: asked, .. }) =
        (&sent[..], &largest)
    else {
        panic!("{sent:?}");
    };
    assert_eq!(command, asked);
}

/// When the link ends, everyone is told once, and what nobody can know is told apart from what
/// was never sent. Nothing of it goes out on the next link.
#[test]
fn nothing_is_ever_sent_again() {
    let mut r = rig();
    r.transport(1, go());
    assert_eq!(r.actions(), [go()]);
    r.notes(2, 2 * PART_BYTES);
    assert_eq!(r.part(), Some(None));
    r.transport(3, go());
    r.request(4, Request::Save);
    r.outbox.fail();
    let mut told = r.told();
    told.sort_by_key(|(n, _)| *n);
    let not_sent = Err(ErrorCode::HostUnreachable);
    let unknown = Err(ErrorCode::OutcomeUnknown);
    assert_eq!(
        told,
        [(1, unknown), (2, not_sent), (3, not_sent), (4, not_sent)]
    );
    r.outbox.fail();
    assert_eq!((r.part(), r.told()), (None, vec![]));
}

/// An answer waits for a window in a queue without a limit, so only as much of one is passed on
/// as an engine sends.
#[test]
fn an_answer_is_as_long_as_what_was_asked_for() {
    let mut r = rig();
    r.request(1, Request::Save);
    let waveform = Request::Waveform {
        cue: id(1),
        start: 0.0,
        end: 1.0,
        buckets: 10,
    };
    r.request(2, waveform.clone());
    r.request(3, waveform);
    let sent: Vec<_> = r
        .arrives()
        .iter()
        .filter_map(ClientMessage::request_id)
        .collect();
    let passed = |r: &mut Rig, length| {
        let heard = |_: &u32| r.outbox.partial(sent[1], length).len() == 1;
        (0..100).filter(heard).count()
    };
    assert_eq!(passed(&mut r, MAX_PARTIAL + 1), 0);
    r.outbox.sent.get_mut(&sent[1].0).unwrap().partials = 0;
    assert_eq!(passed(&mut r, MAX_PARTIAL), 32);
    let yes = Outcome::Ok(Default::default());
    r.outbox.answered(sent[0], &yes, MAX_ANSWER + 1);
    r.outbox.answered(sent[1], &yes, MAX_WAVEFORM);
    r.outbox.answered(sent[2], &yes, MAX_WAVEFORM + 1);
    let unknown = Err(ErrorCode::OutcomeUnknown);
    assert_eq!(r.told(), [(1, unknown), (2, Ok(())), (3, unknown)]);

    // A piece of a picture fits one part. Two are on their way at most, the rest wait here.
    for n in 4..8 {
        let (cue, have) = (id(1), None);
        r.request(n, Request::CueStill { cue, have, from: 0 });
    }
    let sent: Vec<_> = r.arrives().iter().filter_map(|m| m.request_id()).collect();
    assert_eq!(sent.len(), 2);
    r.outbox.answered(sent[0], &yes, MAX_STILL);
    r.outbox.answered(sent[1], &yes, MAX_STILL + 1);
    assert_eq!(r.told(), [(4, Ok(())), (5, unknown)]);
    assert_eq!(r.arrives().len(), 2);
}
