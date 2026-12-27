// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! GO beside other people (NET-06): two or three of them click, step, press GO in two lists, the
//! keys of cues that go to a cue (at once, later, or because another cue aimed them there) and
//! Reset All in any order, each over a link that holds everything back by a time of its own, some
//! so long that it is refused. The model knows what each screen showed, what each request left
//! standing by and the rule, nothing of the programs; what each app says and what the control loop
//! makes of it are compared with it. And whatever the rule says: a GO that starts anything starts
//! the cue its operator pressed it for, and one pressed with nothing of theirs on its way starts
//! it unless somebody had.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, ErrorCode, HotkeyPhase, Outcome, Request, RequestId, ResultData, RuntimeChange,
    ServerMessage, TransportAction, WireCueState, WireGoIgnored, WireWarning,
};
use openlab_core::{
    CollabKey, CollabRights, Command, ContinueMode, Cue, CueId, CueKind, CueListId, Hotkey,
};
use openlab_engine::control::guests::{
    GuestConfig, GuestDoor, GuestFeed, GuestLine, GuestOutput, JoinAnswer, JoinRequest,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{
    ControlConfig, Inbox, Outgoing, ProbeClock, ReplyRx, ReplyTx, reply_channel,
};

use crate::store::{self, Leaves, Store};
use crate::ui::window::head_tests;

/// Two lists somebody presses GO in, by their place here.
const LISTS: [CueListId; 2] = [
    CueListId(uuid::Uuid::from_u128(2)),
    CueListId(uuid::Uuid::from_u128(3)),
];
/// Where the cues with keys are.
const ELSEWHERE: CueListId = CueListId(uuid::Uuid::from_u128(9));
/// The cues of each list, one after the other.
const CUES: [(u128, u128); 2] = [(1, 7), (21, 24)];
/// It goes on to the next by itself, so a GO on it moves the playhead past both.
const CHAIN: u128 = 3;
/// It goes to a cue of the other list.
const CROSSING: u128 = 6;
const CROSSED_TO: u128 = 23;
/// Goes to `TARGET` at once.
const GOTO: u128 = 50;
const TARGET: u128 = 5;
/// Goes to `LATE_TARGET` after a wait, in milliseconds.
const LATE: u128 = 51;
const LATE_TARGET: u128 = 2;
const WAIT: u64 = 400;
/// Starts a cue that does nothing until `AIMS` has aimed it at `GOTO`.
const STARTS: u128 = 52;
const AIMS: u128 = 53;
const NOTHING: u128 = 54;
/// The age from which a start or a move is refused, in milliseconds.
const TOO_LATE: u64 = 1_000;

fn id(n: u128) -> CueId {
    CueId(uuid::Uuid::from_u128(n + 100))
}

fn number(cue: CueId) -> u128 {
    cue.0.as_u128() - 100
}

fn list_of(cue: u128) -> usize {
    usize::from(cue >= CUES[1].0)
}

/// A key no workspace key has.
fn key(cue: u128) -> Hotkey {
    Hotkey {
        key: ["1", "2", "3", "4", "5"][(cue - GOTO) as usize].into(),
        modifiers: Default::default(),
    }
}

/// When a show begins, in milliseconds: the zero of the guests' own clock.
const BEGAN: u64 = 1_000;
/// A GO is pressed between two passes, never on the moment a cue counts as seen.
const HALF: u64 = 5;
/// What the engine's own times may differ by: it works ahead, in blocks.
const SLACK: u64 = 60;

/// What somebody saw stand by in a list: the cue, how many GOs there had been there by then, and how
/// often it had been put somewhere.
type Sight = (Option<u128>, usize, usize);

/// What somebody presses; a list by its place.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Press {
    Click(u128),
    Step(usize, bool),
    Go(usize),
    Reset,
    /// The key of a cue, or its start from another computer.
    Key(u128),
}

/// What goes to the show computer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Put(u128),
    /// In a list, by somebody who saw that and has not seen what their acts from this number on do.
    Go(usize, Sight, usize),
    Reset,
    Key(u128),
}

/// What an act did to a list's playhead.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    Nothing,
    Left(Sight),
    /// It was refused: nobody can say what they would have seen.
    Refused,
}

/// The show computer's half of the rule.
#[derive(Debug)]
struct Host {
    head: [Option<u128>; 2],
    /// The cues GO was pressed for, in each list.
    gone: [Vec<u128>; 2],
    /// How often each list's playhead was put somewhere.
    put: [usize; 2],
    /// `STARTS` starts `GOTO`.
    aimed: bool,
    /// When `LATE` goes to its cue.
    late: Option<u64>,
    /// How long after a GO the next is held off, and when that was.
    interval: u64,
    last_go: Option<u64>,
}

fn after(cue: u128) -> Option<u128> {
    let next = cue + if cue == CHAIN { 2 } else { 1 };
    (next <= CUES[list_of(cue)].1).then_some(next)
}

impl Host {
    /// What somebody sees there who looks now.
    fn stands(&self, list: usize) -> Sight {
        (self.head[list], self.gone[list].len(), self.put[list])
    }

    /// The cues that start, or why nothing does and nothing moves. `did`: what each act of that
    /// person's before did. `held`: a GO was held off, for another was just before it.
    fn takes(
        &mut self,
        act: Act,
        age: u64,
        did: &mut Vec<[Did; 2]>,
        held: bool,
    ) -> Result<Vec<u128>, ErrorCode> {
        let was = self.gone.clone();
        let done = self.does(act, age, did, held);
        let mut this = [Did::Nothing; 2];
        match (&done, act) {
            (Err(_), Act::Put(cue)) => this[list_of(cue)] = Did::Refused,
            (Err(_), Act::Go(list, ..)) => this[list] = Did::Refused,
            (Err(_), _) => this = [Did::Refused; 2],
            (Ok((_, touched)), _) => {
                for list in touched {
                    self.put[*list] += 1;
                    this[*list] = Did::Left(self.stands(*list));
                }
            }
        }
        if done.is_err() {
            assert_eq!(was, self.gone);
        }
        did.push(this);
        done.map(|(started, _)| started)
    }

    /// The cues that start, and the lists whose playhead was put somewhere.
    fn does(
        &mut self,
        act: Act,
        age: u64,
        did: &[[Did; 2]],
        held: bool,
    ) -> Result<(Vec<u128>, Vec<usize>), ErrorCode> {
        if age > TOO_LATE {
            return Err(ErrorCode::TooLate);
        }
        let mut goes_to = |cue: u128| {
            self.head[list_of(cue)] = Some(cue);
            Ok((Vec::new(), vec![list_of(cue)]))
        };
        match act {
            Act::Put(cue) => goes_to(cue),
            Act::Key(GOTO) => goes_to(TARGET),
            Act::Key(STARTS) if self.aimed => goes_to(TARGET),
            Act::Key(cue) => {
                self.aimed |= cue == AIMS;
                if cue == LATE && self.late.is_none() {
                    self.late = Some(WAIT);
                }
                Ok((Vec::new(), Vec::new()))
            }
            Act::Reset => {
                (self.aimed, self.late) = (false, None);
                self.head = CUES.map(|(first, _)| Some(first));
                Ok((Vec::new(), vec![0, 1]))
            }
            Act::Go(list, sight, unseen) => {
                let (cue, since, _) = meant(list, sight, &did[unseen - 1..])?;
                let Some(cue) = cue else {
                    return match self.head[list] {
                        None => Ok((Vec::new(), Vec::new())),
                        Some(_) => Err(ErrorCode::GoOutdated),
                    };
                };
                if self.gone[list][since..].contains(&cue) {
                    return Err(ErrorCode::AlreadyStarted);
                }
                if held {
                    return Ok((Vec::new(), Vec::new()));
                }
                self.head[list] = after(cue);
                self.gone[list].push(cue);
                if cue == CROSSING {
                    self.head[1] = Some(CROSSED_TO);
                    return Ok((vec![cue], vec![list, 1]));
                }
                let along = (cue == CHAIN).then_some(cue + 1);
                Ok(([cue].into_iter().chain(along).collect(), vec![list]))
            }
        }
    }
}

/// What a GO in a list is for, by somebody who saw `sight` and whose last acts, that they have not
/// seen done, did `unseen`.
fn meant(list: usize, sight: Sight, unseen: &[[Did; 2]]) -> Result<Sight, ErrorCode> {
    let last = unseen.iter().rev().map(|did| did[list]);
    match last.into_iter().find(|did| *did != Did::Nothing) {
        // The screen may be ahead of the answers.
        Some(Did::Left(left)) => Ok(if left.2 > sight.2 { left } else { sight }),
        Some(Did::Refused) => Err(ErrorCode::GoOutdated),
        Some(Did::Nothing) | None => Ok(sight),
    }
}

/// Something of somebody's own that is on its way.
#[derive(Clone, Copy, Debug)]
struct Asked {
    nr: usize,
    act: Act,
    /// The answer's `seq`.
    answered: Option<u64>,
    /// They asked for a step from there, in each list.
    lost: [bool; 2],
}

impl Asked {
    /// The cue it leaves standing by in a list as far as they can tell; `None`: nobody can say.
    /// Outside: it has nothing to do with that list.
    fn expects(&self, list: usize) -> Option<Option<u128>> {
        match self.act {
            Act::Put(cue) => (list_of(cue) == list).then_some(Some(cue)),
            Act::Reset => Some(Some(CUES[list].0)),
            Act::Go(..) | Act::Key(_) => Some(None),
        }
    }
}

/// What somebody knows, from what has come to them.
#[derive(Default)]
struct Belief {
    /// For each list the cue drawn as standing by and those before it that hide it still, each with
    /// when it was drawn first.
    drawn: [Vec<(Sight, Option<u64>)>; 2],
    asked: Vec<Asked>,
    acts: usize,
    seq: u64,
    did: Vec<[Did; 2]>,
}

impl Belief {
    /// Until a cue drawn anew is seen, in milliseconds.
    const SEES: u64 = 300;

    fn settle(&mut self) {
        let done = |a: &Asked| a.answered.is_some_and(|seq| seq <= self.seq);
        while let Some(at) = self.asked.iter().position(done) {
            self.asked.remove(at);
        }
    }

    fn sees(&self, list: usize, now: u64) -> Sight {
        let drawn = &self.drawn[list];
        let seen = |at: &Option<u64>| at.is_some_and(|at| now >= at + Self::SEES);
        let newest_seen = drawn.iter().rposition(|(_, at)| seen(at));
        drawn[newest_seen.unwrap_or(0)].0
    }

    /// What a press comes to; `None`: nothing goes out.
    fn presses(&mut self, press: Press, now: u64) -> Option<Act> {
        match press {
            Press::Click(cue) => Some(Act::Put(cue)),
            Press::Reset => Some(Act::Reset),
            Press::Key(cue) => Some(Act::Key(cue)),
            Press::Step(list, down) => {
                let sight = self.sees(list, now);
                let mut last = self.asked.iter_mut().rev();
                let last = last.find(|a| a.expects(list).is_some());
                let from = match last {
                    Some(last) => {
                        let cue = last.expects(list).flatten();
                        last.lost[list] |= cue.is_none();
                        Some(cue?)
                    }
                    None => sight.0,
                };
                let (first, end) = CUES[list];
                let to = match (from, down) {
                    (Some(cue), true) => cue + 1,
                    (Some(cue), false) => cue - 1,
                    (None, true) => first,
                    (None, false) => end,
                };
                (first..=end).contains(&to).then_some(Act::Put(to))
            }
            Press::Go(list) => {
                let mut last = self.asked.iter().rev();
                let last = last.find(|a| a.expects(list).is_some());
                if last.is_some_and(|last| last.lost[list]) {
                    return None;
                }
                let unseen = self.asked.first().map_or(self.acts + 1, |a| a.nr);
                Some(Act::Go(list, self.sees(list, now), unseen))
            }
        }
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
    news: VecDeque<(u64, ServerMessage, [Sight; 2])>,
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

fn memo(n: u128) -> Cue {
    let empty = head_tests::store(head_tests::workspace(LISTS[0]));
    let made = crate::cues::add(&empty, LISTS[0], &[], "memo", None, None);
    let Ok((Command::AddCue { mut cue, .. }, _)) = made else {
        panic!("an add");
    };
    cue.id = id(n);
    cue.kind = CueKind::Memo;
    cue.number = Some(n.to_string());
    cue
}

fn cues((first, last): (u128, u128)) -> Vec<Cue> {
    let made = |n| {
        // It is done at once, and so starts again at each GO for it.
        let mut cue = memo(n);
        if n == CHAIN {
            cue.continue_mode = ContinueMode::AutoContinue;
        }
        if n == CROSSING {
            cue.kind = CueKind::GoTo {
                target: Some(id(CROSSED_TO)),
            };
        }
        cue
    };
    (first..=last).map(made).collect()
}

fn keyed() -> Vec<Cue> {
    let to = |n| Some(id(n));
    let kinds = [
        (GOTO, CueKind::GoTo { target: to(TARGET) }),
        (
            LATE,
            CueKind::GoTo {
                target: to(LATE_TARGET),
            },
        ),
        (
            STARTS,
            CueKind::Start {
                target: to(NOTHING),
            },
        ),
        (
            AIMS,
            CueKind::Target {
                target: to(STARTS),
                new_target: to(GOTO),
            },
        ),
        (NOTHING, CueKind::Memo),
    ];
    let made = |(n, kind)| {
        let mut cue = memo(n);
        cue.kind = kind;
        cue.triggers.hotkey = Some(key(n));
        cue.triggers.hotkey_enabled = true;
        if n == LATE {
            cue.pre_wait = WAIT as f64 / 1000.0;
        }
        cue
    };
    kinds.into_iter().map(made).collect()
}

impl Show {
    fn new(seed: u64, people: usize) -> Self {
        let mut random = Random(seed);
        let dir = tempfile::tempdir().unwrap();
        let mut ws = head_tests::workspace(LISTS[0]);
        let interval = [0, 0, 150, 500][random.below(4) as usize];
        ws.settings.min_go_interval = interval as f64 / 1000.0;
        ws.cue_lists[0].cues = cues(CUES[0]);
        let mut other = ws.cue_lists[0].clone();
        other.id = LISTS[1];
        other.cues = cues(CUES[1]);
        ws.cue_lists.push(other);
        let mut elsewhere = ws.cue_lists[0].clone();
        elsewhere.id = ELSEWHERE;
        elsewhere.cues = keyed();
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
                    drawn: CUES.map(|(first, _)| vec![((Some(first), 0, 0), Some(0))]),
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
                head: CUES.map(|(first, _)| Some(first)),
                gone: Default::default(),
                put: [0; 2],
                aimed: false,
                late: None,
                interval,
                last_go: None,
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
        if let Press::Step(at, down) = press {
            // As the window has it, whose rows are the cues.
            let list = LISTS[at];
            let from = person.store.step_from(list, seconds);
            let mut rows = crate::rows::Rows::default();
            rows.update(&person.store, list);
            let to = match from {
                Leaves::Known(from) => {
                    crate::ui::transport::playhead_by_row(&person.store, from, &rows, down)
                }
                Leaves::Unknown => {
                    person.store.lose_head(list);
                    None
                }
            };
            let expected = person.belief.presses(press, now + HALF);
            let to = to.map(|cue| Act::Put(number(cue)));
            assert_eq!(to, expected, "{who} at {now}: {:#?}", self.log);
            if let Some(Act::Put(cue)) = to {
                self.presses(who, Press::Click(cue));
            }
            return;
        }
        let says = match press {
            Press::Go(at) => person.store.go_seen(LISTS[at], false, seconds),
            _ => None,
        };
        let Some(act) = person.belief.presses(press, now + HALF) else {
            assert_eq!(says, None, "{who} at {now}: {:#?}", self.log);
            return;
        };
        let action = match act {
            Act::Put(cue) => TransportAction::SetPlayhead {
                list: LISTS[list_of(cue)],
                cue: Some(id(cue)),
            },
            Act::Reset => TransportAction::ResetAll,
            Act::Key(cue) => TransportAction::Start {
                cue: id(cue),
                audition: false,
            },
            Act::Go(_, (sees, ..), unseen) => {
                let says = says.expect("it is known");
                let TransportAction::GoSeen { cue, pending, .. } = &says else {
                    panic!("{says:?}");
                };
                let believes = (sees, person.belief.acts + 1 - unseen);
                let says_so = (cue.map(number), *pending as usize);
                assert_eq!(says_so, believes, "{who} at {now}: {:#?}", self.log);
                says
            }
        };
        self.log.push(format!("{now}: {who} {act:?}"));
        let request = self.s.request_id();
        person.belief.acts += 1;
        let nr = person.belief.acts;
        person.belief.asked.push(Asked {
            nr,
            act,
            answered: None,
            lost: [false; 2],
        });
        let (counted, message) = if let (Act::Key(cue), 0) = (act, who) {
            let Hotkey { key, modifiers } = key(cue);
            person.store.hotkey_sent(nr as u64);
            let message = ClientMessage::Hotkey {
                id: request,
                key,
                modifiers,
                phase: HotkeyPhase::Down,
            };
            (store::Press::Hotkey(nr as u64), message)
        } else {
            let sent = person.store.transport_sent(&action);
            let message = ClientMessage::Transport {
                id: request,
                action,
            };
            (store::Press::Transport(sent), message)
        };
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
            message,
        });
    }

    /// The show computer carries out what has come to it from `who`.
    fn arrives(&mut self, who: usize, sent: Sent) {
        let Sent {
            pressed,
            nr,
            act,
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
        let news = self.s.take_outbound_tagged();
        let runtime = news.iter().filter_map(|out| match &out.message {
            ServerMessage::Runtime { changes, .. } => Some(changes),
            _ => None,
        });
        let (mut started, mut held) = (Vec::new(), false);
        for change in runtime.flatten() {
            match change {
                RuntimeChange::CueState {
                    cue,
                    state: WireCueState::Running,
                    ..
                } => started.extend(Some(number(*cue)).filter(|n| *n < GOTO)),
                RuntimeChange::Warning {
                    warning: WireWarning::GoIgnored { reason, .. },
                } => held |= *reason == WireGoIgnored::DoubleGo,
                _ => {}
            }
        }
        let did = &mut self.people[who].belief.did;
        // Whatever the rule says, nobody hears a cue they did not press GO for.
        if let Some(first) = started.first() {
            let Act::Go(list, sight, unseen) = act else {
                panic!("{act:?} started {first}: {:#?}", self.log);
            };
            let meant = meant(list, sight, &did[unseen - 1..]).map(|(cue, ..)| cue);
            assert_eq!(Ok(Some(*first)), meant, "{:#?}", self.log);
        }
        let gone = self.host.gone.clone();
        let expected = self.host.takes(act, age, did, held);
        self.log.push(format!(
            "{}: carried out {who} {act:?}: {expected:?}{}",
            self.now,
            if held { ", held off" } else { "" }
        ));
        // It is held off just while it should be.
        let since = self.host.last_go.map(|at| self.now - at);
        if held {
            let soon = since.is_some_and(|since| since <= self.host.interval + SLACK);
            assert!(self.host.interval > 0 && soon, "{:#?}", self.log);
        }
        if expected.as_ref().is_ok_and(|started| !started.is_empty()) {
            let over = since.is_none_or(|since| since + SLACK >= self.host.interval);
            assert!(over, "{:#?}", self.log);
            self.host.last_go = Some(self.now);
        }
        if self.host.late == Some(WAIT) {
            self.host.late = Some(self.now + WAIT);
        }
        answers.extend(self.tell(news, Some(who)));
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
        // Nor is a GO refused with nothing of theirs on its way, but for a cue somebody else started.
        if let (Act::Go(list, (Some(cue), since, _), unseen), Err(_)) = (act, &seq)
            && unseen == nr
            && age <= TOO_LATE
        {
            assert!(gone[list][since..].contains(&cue), "{:#?}", self.log);
        }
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
        self.same(started, expected.unwrap_or_default());
    }

    /// The show's news go on their way to everybody. The answers `to` got.
    fn tell(&mut self, news: Vec<Outgoing>, to: Option<usize>) -> Vec<ServerMessage> {
        let stands = [0, 1].map(|list| self.host.stands(list));
        let mut answers = Vec::new();
        for (n, person) in self.people.iter_mut().enumerate() {
            let (now, slow, random) = (self.now, person.slow, &mut self.random);
            if let Some((_, feed)) = &mut person.link {
                while let Some(out) = feed.try_next() {
                    if let GuestOutput::Message(message) = out
                        && Some(n) == to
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
                    person.news.push_back((at, message, stands));
                }
            }
        }
        answers
    }

    /// The show goes on to now.
    fn plays_on(&mut self) {
        self.s.run_until((self.now - BEGAN) * 8);
        let news = self.s.take_outbound_tagged();
        // Nothing else moves a playhead by itself, and it is told where it stood there already too.
        let goes = |out: &Outgoing| match &out.message {
            ServerMessage::Runtime { changes, .. } => {
                (changes.iter()).any(|c| matches!(c, RuntimeChange::Playhead { .. }))
            }
            _ => false,
        };
        if news.iter().any(goes) {
            let due = self.host.late.take().expect("the late one alone");
            assert!(self.now.abs_diff(due) <= SLACK, "{:#?}", self.log);
            self.log.push(format!("{}: the late one goes", self.now));
            self.host.head[0] = Some(LATE_TARGET);
            self.host.put[0] += 1;
        }
        let overdue = self.host.late.is_some_and(|due| self.now > due + SLACK);
        assert!(!overdue, "{:#?}", self.log);
        self.tell(news, None);
        self.same(Vec::new(), Vec::new());
    }

    /// `started`: the cues that began a run just now.
    fn same(&self, mut started: Vec<u128>, expected: Vec<u128>) {
        let engine = self.s.control().engine();
        started.sort_unstable();
        assert_eq!(started, expected, "{:#?}", self.log);
        let heads = LISTS.map(|list| engine.playhead(list).map(number));
        assert_eq!(heads, self.host.head, "{:#?}", self.log);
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
            while let Some((_, message, stands)) =
                person.news.pop_front_if(|(at, ..)| *at <= self.now)
            {
                let ServerMessage::Runtime { seq, changes } = &message else {
                    panic!("only those are sent");
                };
                for change in changes {
                    if let RuntimeChange::Playhead { list, cue, by, .. } = change
                        && let Some(at) = LISTS.iter().position(|l| l == list)
                    {
                        let belief = &mut person.belief;
                        let theirs = matches!(by, Some(openlab_core::protocol::Mover::Person(_)));
                        if !theirs {
                            belief.drawn[at].clear();
                        }
                        let drawn = (!theirs).then_some(0);
                        // It can go to the cue seen first, and on from there.
                        let sight = (cue.map(number), stands[at].1, stands[at].2);
                        belief.drawn[at].push((sight, drawn));
                    }
                }
                person.belief.seq = *seq;
                assert_eq!(person.store.apply(message), crate::store::Applied::Yes);
                person.belief.settle();
            }
            person.store.heads_drawn(self.now as f64 / 1000.0);
            for (_, drawn) in person.belief.drawn.iter_mut().flatten() {
                drawn.get_or_insert(self.now);
            }
        }
    }

    fn pass(&mut self, ms: u64) {
        for _ in 0..ms.div_ceil(10) {
            self.now += 10;
            self.clock.store(self.now, Ordering::Release);
            self.plays_on();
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
    let Ok(JoinAnswer::Joined(line, feed, _)) = joining.answer.try_recv() else {
        panic!("did not join");
    };
    let rights = CollabRights::ALL;
    ask(
        s,
        Request::SetGuestRights {
            key,
            rights: rights.into(),
        },
    );
    (line, feed)
}

#[test]
fn a_go_beside_other_people_follows_the_rule_in_any_order() {
    for seed in 0..24 {
        let mut show = Show::new(seed, 2 + (seed % 2) as usize);
        for _ in 0..40 {
            let who = show.random.below(show.people.len() as u64) as usize;
            // More at once than that is refused of a guest, and no hand is that fast.
            if show.people[who].belief.asked.len() < 6 {
                let list = usize::from(show.random.below(3) == 0);
                let (first, last) = CUES[list];
                let press = match show.random.below(16) {
                    0 | 1 => Press::Click(
                        first + u128::from(show.random.below((last - first + 1) as u64)),
                    ),
                    2 | 3 => Press::Step(list, true),
                    4 => Press::Step(list, false),
                    5 => Press::Key(GOTO),
                    6 => Press::Key(LATE),
                    7 => Press::Key(STARTS),
                    8 => Press::Key(AIMS),
                    9 => Press::Reset,
                    _ => Press::Go(list),
                };
                show.presses(who, press);
            }
            let most = if show.random.below(3) == 0 { 900 } else { 120 };
            let ms = show.random.below(most);
            show.pass(ms);
        }
        show.pass(4_000);
        // Everything has arrived: everybody sees the same, and GO is for it.
        for (at, list) in LISTS.into_iter().enumerate() {
            let head = show.host.head[at];
            for person in &show.people {
                assert_eq!(person.store.playhead(list).map(number), head);
                assert!(person.belief.asked.is_empty(), "{:#?}", show.log);
                assert_eq!(person.belief.sees(at, show.now + HALF).0, head);
            }
        }
    }
}
