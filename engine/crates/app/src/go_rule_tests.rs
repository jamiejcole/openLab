// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! GO beside other people (NET-06): two or three of them click, step, press GO, a GoTo cue's key
//! and Reset All in any order, each over a link that holds everything back by a time of its own,
//! some so long that it is refused. The model knows what each screen showed and the rule, nothing
//! of the programs; what each app says and what the control loop makes of it are compared with it.
//! And whatever the rule says: a GO that starts anything starts the cue its operator pressed it
//! for.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, ErrorCode, HotkeyPhase, Outcome, Request, RequestId, ResultData, RuntimeChange,
    Seen, ServerMessage, TransportAction, WireCueState,
};
use openlab_core::{
    CollabKey, CollabRights, Command, ContinueMode, Cue, CueId, CueKind, CueListId, Hotkey, Leaves,
};
use openlab_engine::control::guests::{
    GuestConfig, GuestDoor, GuestFeed, GuestLine, GuestOutput, JoinAnswer, JoinRequest,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{ControlConfig, Inbox, ProbeClock, ReplyRx, ReplyTx, reply_channel};

use crate::store::{self, Store};
use crate::ui::window::head_tests;

const LIST: CueListId = CueListId(uuid::Uuid::from_u128(2));
/// Where the GoTo cue is.
const ELSEWHERE: CueListId = CueListId(uuid::Uuid::from_u128(9));
const CUES: u128 = 7;
/// It goes on to the next by itself, so a GO on it moves the playhead past both.
const CHAIN: u128 = 3;
const GOTO: u128 = 50;
/// Where that puts the playhead.
const TARGET: u128 = 5;
/// The age from which a start or a move is refused, in milliseconds.
const TOO_LATE: u64 = 1_000;

fn id(n: u128) -> CueId {
    CueId(uuid::Uuid::from_u128(n + 100))
}

fn number(cue: CueId) -> u128 {
    cue.0.as_u128() - 100
}

fn key() -> Hotkey {
    Hotkey {
        key: "g".into(),
        modifiers: Default::default(),
    }
}

/// When a show begins, in milliseconds: the zero of the guests' own clock.
const BEGAN: u64 = 1_000;
/// A GO is pressed between two passes, never on the moment a cue counts as seen.
const HALF: u64 = 5;

/// What somebody saw stand by: the cue, and how much had been done by then in the whole show.
type Sight = (Option<u128>, usize);

/// What somebody presses.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    Click(u128),
    Step(bool),
    Go,
    Reset,
    /// The key of the GoTo cue, or its start from another computer.
    GoTo,
}

/// What goes to the show computer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Put(u128),
    /// For what they saw, or for what their act of this number leaves.
    Go(Result<Sight, usize>),
    Reset,
    GoTo,
}

/// The show computer's half of the rule.
#[derive(Debug)]
struct Host {
    head: Option<u128>,
    /// All that was done: the cue a GO was for.
    done: Vec<Option<u128>>,
}

fn after(cue: u128) -> Option<u128> {
    let next = cue + if cue == CHAIN { 2 } else { 1 };
    (next <= CUES).then_some(next)
}

impl Host {
    /// The cues that start, or why nothing does and nothing moves. `left`: what each act of that
    /// person's before left standing by; `None`: refused, or it did nothing.
    fn takes(
        &mut self,
        act: Act,
        age: u64,
        left: &mut Vec<Option<Sight>>,
    ) -> Result<Vec<u128>, ErrorCode> {
        let done = self.does(act, age, left);
        let stands = (self.head, self.done.len());
        let certain = done.as_ref().is_ok_and(|(_, certain)| *certain);
        left.push(certain.then_some(stands));
        done.map(|(started, _)| started)
    }

    fn does(
        &mut self,
        act: Act,
        age: u64,
        left: &[Option<Sight>],
    ) -> Result<(Vec<u128>, bool), ErrorCode> {
        if age > TOO_LATE {
            return Err(ErrorCode::TooLate);
        }
        let was = self.head;
        match act {
            Act::Put(cue) => self.head = Some(cue),
            Act::Reset => self.head = Some(1),
            Act::GoTo => self.head = Some(TARGET),
            Act::Go(seen) => {
                let seen = seen.or_else(|nr| left[nr - 1].ok_or(ErrorCode::GoOutdated));
                let (cue, since) = seen?;
                let Some(cue) = cue else {
                    return match self.head {
                        None => Ok((Vec::new(), false)),
                        Some(_) => Err(ErrorCode::GoOutdated),
                    };
                };
                if self.done[since..].contains(&Some(cue)) {
                    return Err(ErrorCode::AlreadyStarted);
                }
                self.head = after(cue);
                self.done.push(Some(cue));
                let along = (cue == CHAIN).then_some(cue + 1);
                return Ok(([cue].into_iter().chain(along).collect(), true));
            }
        }
        self.done.push(None);
        Ok((Vec::new(), act != Act::GoTo || self.head != was))
    }
}

/// Something of somebody's own that is on its way.
#[derive(Clone, Copy, Debug)]
struct Asked {
    nr: usize,
    act: Act,
    /// The cue they expect to stand by after it.
    expects: Option<u128>,
    /// The answer's `seq`.
    answered: Option<u64>,
    /// They asked for a step from there.
    lost: bool,
}

/// What somebody knows, from what has come to them.
#[derive(Default)]
struct Belief {
    /// The cue drawn as standing by and those before it that hide it still, each with when it
    /// was drawn first and how many acts of their own had been made as it came.
    drawn: Vec<(Sight, Option<u64>, usize)>,
    asked: Vec<Asked>,
    acts: usize,
    seq: u64,
    left: Vec<Option<Sight>>,
}

impl Belief {
    /// Until a cue drawn anew is seen, in milliseconds.
    const SEES: u64 = 300;

    fn settle(&mut self) {
        let done = |a: &Asked| a.answered.is_some_and(|seq| seq <= self.seq);
        while let Some(at) = self.asked.iter().position(done) {
            let Asked { nr, act, .. } = self.asked.remove(at);
            // Whatever had come before their own move is no surprise after it.
            if matches!(act, Act::Put(_) | Act::Reset) {
                let last = self.drawn.len() - 1;
                let known = self.drawn.iter().rposition(|(.., acts)| *acts < nr);
                self.drawn.drain(..known.unwrap_or(0).min(last));
            }
        }
    }

    fn sees(&self, now: u64) -> Sight {
        let seen = |at: &Option<u64>| at.is_some_and(|at| now >= at + Self::SEES);
        let newest_seen = self.drawn.iter().rposition(|(_, at, _)| seen(at));
        self.drawn[newest_seen.unwrap_or(0)].0
    }

    /// What a press comes to, with the cue they expect to stand by after it, and for a GO the one
    /// they press it for; `None`: nothing goes out.
    fn presses(&mut self, press: Press, now: u64) -> Option<(Act, Option<u128>, Option<u128>)> {
        let sight = self.sees(now);
        let last = self.asked.last_mut();
        Some(match press {
            Press::Click(cue) => (Act::Put(cue), Some(cue), None),
            Press::Reset => (Act::Reset, Some(1), None),
            Press::GoTo => (Act::GoTo, Some(TARGET), None),
            Press::Step(down) => {
                let from = match last {
                    Some(last) if !matches!(last.act, Act::Put(_) | Act::Reset) => {
                        last.lost = true;
                        return None;
                    }
                    Some(last) => last.expects,
                    None => sight.0,
                };
                let to = match (from, down) {
                    (Some(cue), true) => cue + 1,
                    (Some(cue), false) => cue - 1,
                    (None, true) => 1,
                    (None, false) => CUES,
                };
                if !(1..=CUES).contains(&to) {
                    return None;
                }
                (Act::Put(to), Some(to), None)
            }
            Press::Go => {
                let (seen, cue) = match last {
                    Some(last) if last.lost => return None,
                    Some(last) => (Err(last.nr), last.expects),
                    None => (Ok(sight), sight.0),
                };
                (Act::Go(seen), cue.and_then(after), cue)
            }
        })
    }
}

struct Person {
    store: Store,
    belief: Belief,
    link: Option<(GuestLine, GuestFeed)>,
    /// How long the link holds each thing back, at most.
    slow: u64,
    up: VecDeque<Sent>,
    /// The show's news and the answers: each in its own order, one may overtake the other.
    news: VecDeque<(u64, ServerMessage, usize)>,
    answers: VecDeque<(u64, usize, Option<u64>)>,
    /// How the store counts each act, in order.
    counted: Vec<store::Press>,
}

/// An act on its way up.
struct Sent {
    pressed: u64,
    arrives: u64,
    nr: usize,
    act: Act,
    /// The cue a GO was pressed for.
    meant: Option<u128>,
    message: ClientMessage,
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

fn later<T>(
    queue: &VecDeque<T>,
    at: impl Fn(&T) -> u64,
    now: u64,
    slow: u64,
    random: &mut Random,
) -> u64 {
    let wait = now + random.below(slow + 1);
    queue.back().map_or(wait, |last| wait.max(at(last)))
}

struct Show {
    s: OfflineShow,
    /// Where the answers to the show computer's own window go.
    answers: (ReplyTx, ReplyRx),
    people: Vec<Person>,
    host: Host,
    clock: Arc<AtomicU64>,
    now: u64,
    random: Random,
    log: Vec<String>,
    _dir: tempfile::TempDir,
}

fn cues() -> Vec<Cue> {
    (1..=CUES)
        .map(|n| {
            let empty = head_tests::store(head_tests::workspace(LIST));
            let made = crate::cues::add(&empty, LIST, &[], "memo", None, None);
            let Ok((Command::AddCue { mut cue, .. }, _)) = made else {
                panic!("an add");
            };
            cue.id = id(n);
            cue.kind = CueKind::Memo;
            cue.number = Some(n.to_string());
            // It is done at once, and so starts again at each GO for it.
            if n == CHAIN {
                cue.continue_mode = ContinueMode::AutoContinue;
            }
            cue
        })
        .collect()
}

fn go_to() -> Cue {
    let mut cue = cues().remove(0);
    cue.id = id(GOTO);
    cue.number = None;
    cue.kind = CueKind::GoTo {
        target: Some(id(TARGET)),
    };
    cue.triggers.hotkey = Some(key());
    cue.triggers.hotkey_enabled = true;
    cue
}

impl Show {
    fn new(seed: u64, people: usize) -> Self {
        let mut random = Random(seed);
        let dir = tempfile::tempdir().unwrap();
        let mut ws = head_tests::workspace(LIST);
        ws.settings.min_go_interval = 0.0;
        ws.cue_lists[0].cues = cues();
        let mut elsewhere = ws.cue_lists[0].clone();
        elsewhere.id = ELSEWHERE;
        elsewhere.cues = vec![go_to()];
        ws.cue_lists.push(elsewhere);
        let clock = Arc::new(AtomicU64::new(BEGAN));
        let (base, ms) = (Instant::now(), Arc::clone(&clock));
        let guests = GuestConfig::new(ProbeClock::new(move || {
            base + Duration::from_millis(ms.load(Ordering::Acquire))
        }));
        let mut config = ControlConfig::new(8_000, 64);
        config.guests = Some(guests.clone());
        config.app_dirs = Some(openlab_engine::persist::AppDirs::new(dir.path()));
        config.show_path = Some(dir.path().join("show.openlab"));
        let mut mixer = openlab_engine::host::device_mixer_config(8_000, 2);
        mixer.max_block_frames = 64;
        let mut s = OfflineShow::new(ws, mixer, config).unwrap();
        let door = GuestDoor::new(&guests, s.inbox());
        ask(&mut s, Request::SetSharing { on: true });
        ask(&mut s, Request::SetAskFirst { on: false });
        let mut all = Vec::new();
        for n in 0..people {
            let link = (n > 0).then(|| join(&mut s, &door, u8::try_from(n).unwrap()));
            all.push(Person {
                store: Store::new(snapshot(&mut s)),
                belief: Belief {
                    drawn: vec![((Some(1), 0), Some(0), 0)],
                    ..Belief::default()
                },
                link,
                slow: if n == 0 { 5 } else { random.below(1_400) },
                up: VecDeque::new(),
                news: VecDeque::new(),
                answers: VecDeque::new(),
                counted: Vec::new(),
            });
        }
        s.take_outbound_tagged();
        for person in &mut all {
            person.store = Store::new(snapshot(&mut s));
            person.belief.seq = person.store.runtime_seq();
        }
        Self {
            s,
            answers: reply_channel(),
            people: all,
            host: Host {
                head: Some(1),
                done: Vec::new(),
            },
            clock,
            now: BEGAN,
            random,
            log: Vec::new(),
            _dir: dir,
        }
    }

    /// Somebody presses something: it is on its way from now, if anything is.
    fn presses(&mut self, who: usize, press: Press) {
        let now = self.now;
        let seconds = (now + HALF) as f64 / 1000.0;
        let person = &mut self.people[who];
        if let Press::Step(down) = press {
            // As the window has it, whose rows are the cues.
            let from = person.store.step_from(LIST, seconds);
            let mut rows = crate::rows::Rows::default();
            rows.update(&person.store, LIST);
            let to = match from {
                Leaves::Known(from) => {
                    crate::ui::transport::playhead_by_row(&person.store, from, &rows, down)
                }
                Leaves::Unknown => {
                    person.store.lose_head(LIST);
                    None
                }
            };
            let expected = person.belief.presses(press, now + HALF);
            let to = to.map(|cue| Act::Put(number(cue)));
            assert_eq!(to, expected.map(|(act, ..)| act), "{:#?}", self.log);
            if let Some(Act::Put(cue)) = to {
                self.presses(who, Press::Click(cue));
            }
            return;
        }
        let list = LIST;
        let seen = (press == Press::Go).then(|| person.store.seen(list, seconds));
        let Some((act, expects, meant)) = person.belief.presses(press, now + HALF) else {
            assert_eq!(seen, Some(None), "{who} at {now}: {:#?}", self.log);
            return;
        };
        let action = match act {
            Act::Put(cue) => TransportAction::SetPlayhead {
                list,
                cue: Some(id(cue)),
            },
            Act::Reset => TransportAction::ResetAll,
            Act::GoTo => TransportAction::Start {
                cue: id(GOTO),
                audition: false,
            },
            Act::Go(sight) => {
                let seen = seen.flatten().expect("it is known");
                let says = match seen {
                    Seen::At { cue, .. } => Some(cue.map(number)),
                    Seen::After(_) => None,
                };
                let believes = sight.ok().map(|(cue, _)| cue);
                assert_eq!(says, believes, "{who} at {now}: {:#?}", self.log);
                TransportAction::GoSeen {
                    list,
                    seen,
                    audition: false,
                }
            }
        };
        self.log.push(format!("{now}: {who} {act:?}"));
        let request = self.s.request_id();
        person.belief.acts += 1;
        let nr = person.belief.acts;
        person.belief.asked.push(Asked {
            nr,
            act,
            expects,
            answered: None,
            lost: false,
        });
        let (counted, message) = if act == Act::GoTo && who == 0 {
            let Hotkey {
                key: name,
                modifiers,
            } = key();
            let phase = HotkeyPhase::Down;
            person.store.hotkey_sent(nr as u64, &key(), phase);
            let message = ClientMessage::Hotkey {
                id: request,
                key: name,
                modifiers,
                phase,
            };
            (store::Press::Hotkey(nr as u64), message)
        } else {
            let mut action = action;
            let sent = person.store.transport_sent(&action);
            person.store.number_seen(&mut action);
            let message = ClientMessage::Transport {
                id: request,
                action,
            };
            (store::Press::Transport(sent), message)
        };
        person.store.head_request(counted, request);
        person.counted.push(counted);
        let arrives = later(
            &person.up,
            |sent| sent.arrives,
            now,
            person.slow,
            &mut self.random,
        );
        person.up.push_back(Sent {
            pressed: now,
            arrives,
            nr,
            act,
            meant,
            message,
        });
    }

    /// The show computer carries out what has come to it from `who`.
    fn arrives(&mut self, who: usize, sent: Sent) {
        let Sent {
            pressed,
            nr,
            act,
            meant,
            message,
            ..
        } = sent;
        let request = message.request_id().unwrap();
        let mut answers = Vec::new();
        match &self.people[who].link {
            None => {
                let reply = self.answers.0.clone();
                self.s
                    .inbox()
                    .send(Inbox::Client { message, reply })
                    .unwrap();
                self.s.tick();
                answers.extend(std::iter::from_fn(|| self.answers.1.try_recv().ok()));
            }
            Some((line, _)) => {
                line.send(message, Some(pressed - BEGAN)).unwrap();
                self.s.tick();
            }
        }
        let age = if who == 0 { 0 } else { self.now - pressed };
        let left = &mut self.people[who].belief.left;
        let expected = self.host.takes(act, age, left);
        let done = self.host.done.len();
        self.log.push(format!(
            "{}: carried out {who} {act:?}: {expected:?}",
            self.now
        ));
        let news = self.s.take_outbound_tagged();
        let mut started = Vec::new();
        for out in &news {
            if let ServerMessage::Runtime { changes, .. } = &out.message {
                started.extend(changes.iter().filter_map(|change| match change {
                    RuntimeChange::CueState {
                        cue,
                        state: WireCueState::Running,
                        ..
                    } => Some(number(*cue)).filter(|n| *n <= CUES),
                    _ => None,
                }));
            }
        }
        for (n, person) in self.people.iter_mut().enumerate() {
            let (now, slow, random) = (self.now, person.slow, &mut self.random);
            if let Some((_, feed)) = &mut person.link {
                while let Some(out) = feed.try_next() {
                    if let GuestOutput::Message(message) = out
                        && n == who
                    {
                        answers.push(*message);
                    }
                }
            }
            for out in &news {
                let message = match &person.link {
                    Some((_, feed)) => feed.broadcast(out),
                    None => Some(out.message.clone()),
                };
                if let Some(message @ ServerMessage::Runtime { .. }) = message {
                    let at = later(&person.news, |(at, ..)| *at, now, slow, random);
                    person.news.push_back((at, message, done));
                }
            }
        }
        let outcome = answers.into_iter().find_map(|answer| match answer {
            ServerMessage::Result { id, outcome } if id == request => Some(outcome),
            _ => None,
        });
        let seq = match outcome.expect("an answer") {
            Outcome::Ok(ok) => match ok.data {
                Some(ResultData::Transport { seq }) => Ok(seq),
                Some(ResultData::Acted { docs }) => Ok(docs[0].seq),
                other => panic!("{other:?}"),
            },
            Outcome::Error(e) => Err(e.code),
        };
        let refused = |e: Option<&ErrorCode>| e.cloned();
        assert_eq!(
            refused(seq.as_ref().err()),
            refused(expected.as_ref().err()),
            "{:#?}",
            self.log
        );
        let person = &mut self.people[who];
        let (now, slow) = (self.now, person.slow);
        let at = later(&person.answers, |(at, ..)| *at, now, slow, &mut self.random);
        person.answers.push_back((at, nr, seq.ok()));
        // Whatever the rule says, nobody hears a cue they did not press GO for.
        if let Some(first) = started.first() {
            assert_eq!(Some(*first), meant, "{:#?}", self.log);
        }
        self.same(started, expected.unwrap_or_default());
    }

    /// `started`: the cues that began a run just now.
    fn same(&self, mut started: Vec<u128>, expected: Vec<u128>) {
        let engine = self.s.control().engine();
        started.sort_unstable();
        assert_eq!(started, expected, "{:#?}", self.log);
        let head = engine.playhead(LIST).map(number);
        assert_eq!(head, self.host.head, "{:#?}", self.log);
    }

    /// Everything due by now gets where it goes, and everybody's window is drawn.
    fn deliver(&mut self) {
        for who in 0..self.people.len() {
            while let Some(sent) =
                (self.people[who].up).pop_front_if(|sent| sent.arrives <= self.now)
            {
                self.arrives(who, sent);
            }
        }
        for person in &mut self.people {
            while let Some((_, nr, seq)) = person.answers.pop_front_if(|(at, ..)| *at <= self.now) {
                match person.counted[nr - 1] {
                    store::Press::Transport(sent) => person.store.transport_answered(sent, seq),
                    hotkey => person.store.head_answered(hotkey, seq),
                }
                let asked = &mut person.belief.asked;
                let at = asked.iter().position(|a| a.nr == nr).unwrap();
                match seq {
                    Some(seq) => asked[at].answered = Some(seq),
                    None => drop(asked.remove(at)),
                }
                person.belief.settle();
            }
            while let Some((_, message, done)) =
                person.news.pop_front_if(|(at, ..)| *at <= self.now)
            {
                let ServerMessage::Runtime { seq, changes } = &message else {
                    panic!("only those are sent");
                };
                for change in changes {
                    if let RuntimeChange::Playhead { list, cue, by, .. } = change
                        && *list == LIST
                    {
                        let belief = &mut person.belief;
                        let theirs = matches!(by, Some(openlab_core::protocol::Mover::Person(_)));
                        if !theirs {
                            belief.drawn.clear();
                        }
                        let drawn = (!theirs).then_some(0);
                        let sight = (cue.map(number), done);
                        belief.drawn.push((sight, drawn, belief.acts));
                    }
                }
                person.belief.seq = *seq;
                assert_eq!(person.store.apply(message), crate::store::Applied::Yes);
                person.belief.settle();
            }
            person.store.heads_drawn(self.now as f64 / 1000.0);
            for (_, drawn, _) in &mut person.belief.drawn {
                drawn.get_or_insert(self.now);
            }
        }
    }

    fn pass(&mut self, ms: u64) {
        for _ in 0..ms.div_ceil(10) {
            self.now += 10;
            self.clock.store(self.now, Ordering::Release);
            self.deliver();
        }
    }
}

fn ask(s: &mut OfflineShow, request: Request) {
    let id = s.request_id();
    let replies = s.send(ClientMessage::Request { id, request });
    let done = |m: &ServerMessage| matches!(m, ServerMessage::Result { outcome: Outcome::Ok(_), id: of } if *of == id);
    assert!(replies.iter().any(done), "{replies:?}");
}

fn snapshot(s: &mut OfflineShow) -> openlab_core::protocol::Snapshot {
    let id: RequestId = s.request_id();
    let replies = s.send(ClientMessage::Request {
        id,
        request: Request::Snapshot,
    });
    let found = replies.into_iter().find_map(|m| match m {
        ServerMessage::Snapshot { snapshot } => Some(*snapshot),
        _ => None,
    });
    found.unwrap()
}

fn join(s: &mut OfflineShow, door: &GuestDoor, n: u8) -> (GuestLine, GuestFeed) {
    let key = CollabKey::from_hash([n; 32]);
    let (asks, asked) = (door.clone(), key.clone());
    let asks = std::thread::spawn(move || {
        use openlab_engine::net::collab::People as _;
        asks.remember(&asked, "Desk")
    });
    while !asks.is_finished() {
        s.wait_step();
        s.tick();
    }
    asks.join().unwrap().unwrap();
    let mut joining = door.join(JoinRequest {
        key: key.clone(),
        name: "Desk".into(),
        address: "192.0.2.1".into(),
        workspace: None,
    });
    s.tick();
    let Ok(JoinAnswer::Joined(line, feed)) = joining.answer.try_recv() else {
        panic!("did not join");
    };
    let rights = CollabRights::ALL;
    ask(s, Request::SetGuestRights { key, rights });
    (line, feed)
}

#[test]
fn a_go_beside_other_people_follows_the_rule_in_any_order() {
    for seed in 0..60 {
        let mut show = Show::new(seed, 2 + (seed % 2) as usize);
        for _ in 0..40 {
            let who = show.random.below(show.people.len() as u64) as usize;
            // More at once than that is refused of a guest, and no hand is that fast.
            if show.people[who].belief.asked.len() < 6 {
                let press = match show.random.below(12) {
                    0 | 1 => Press::Click(1 + u128::from(show.random.below(CUES as u64))),
                    2 | 3 => Press::Step(true),
                    4 => Press::Step(false),
                    5 => Press::GoTo,
                    6 => Press::Reset,
                    _ => Press::Go,
                };
                show.presses(who, press);
            }
            let most = if show.random.below(3) == 0 { 900 } else { 120 };
            let ms = show.random.below(most);
            show.pass(ms);
        }
        show.pass(4_000);
        // Everything has arrived: everybody sees the same, and GO is for it.
        let head = show.host.head;
        for person in &show.people {
            assert_eq!(person.store.playhead(LIST).map(number), head);
            assert!(person.belief.asked.is_empty(), "{:#?}", show.log);
            assert_eq!(person.belief.sees(show.now + HALF).0, head);
        }
    }
}
