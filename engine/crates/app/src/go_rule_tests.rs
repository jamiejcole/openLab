// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! GO beside other people (NET-06): two or three of them move the playhead, step it and press GO
//! in any order, each over a link that holds everything back by a time of its own. What each app
//! sends ([`Store::go_as`]) and what the control loop makes of it are compared with the rule
//! written down plainly here.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, ErrorCode, Outcome, Request, RequestId, ResultData, RuntimeChange,
    ServerMessage, TransportAction, WireCueState,
};
use openlab_core::{
    CollabKey, CollabRights, Command, ContinueMode, Cue, CueId, CueKind, CueListId,
};
use openlab_engine::control::guests::{
    GuestConfig, GuestDoor, GuestFeed, GuestLine, GuestOutput, JoinAnswer, JoinRequest,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{ControlConfig, ProbeClock};

use crate::store::Store;
use crate::ui::window::head_tests;

const LIST: CueListId = CueListId(uuid::Uuid::from_u128(2));
const CUES: u128 = 7;
/// It goes on to the next by itself, so a GO on it moves the playhead past both.
const CHAIN: u128 = 3;

fn id(n: u128) -> CueId {
    CueId(uuid::Uuid::from_u128(n + 100))
}

fn number(cue: CueId) -> u128 {
    cue.0.as_u128() - 100
}

/// When a show begins, in milliseconds: the zero of the guests' own clock.
const BEGAN: u64 = 1_000;
/// A GO is pressed between two passes, never on the moment a cue counts as seen.
const HALF: u64 = 5;

/// What somebody does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Move(u128),
    Step(bool),
    /// With the cue it names.
    Go(Option<u128>),
}

/// The show computer's half of the rule.
#[derive(Debug)]
struct Host {
    head: Option<u128>,
    /// What GOs were for since the last move by hand.
    went: Vec<u128>,
}

impl Host {
    fn after(cue: u128) -> Option<u128> {
        let next = cue + if cue == CHAIN { 2 } else { 1 };
        (next <= CUES).then_some(next)
    }

    fn put(&mut self, cue: Option<u128>) {
        if self.head != cue {
            self.head = cue;
            self.went.clear();
        }
    }

    /// The cues that start; `None`: refused, the cue was started already.
    fn takes(&mut self, act: Act) -> Option<Vec<u128>> {
        match act {
            Act::Move(cue) => self.put(Some(cue)),
            Act::Step(true) => {
                if let Some(cue) = self.head {
                    self.put(Some(cue + 1).filter(|next| *next <= CUES));
                }
            }
            Act::Step(false) => match self.head {
                Some(cue) if cue > 1 => self.put(Some(cue - 1)),
                Some(_) => {}
                None => self.put(Some(CUES)),
            },
            Act::Go(named) => {
                if let Some(cue) = named.filter(|cue| self.head != Some(*cue)) {
                    if self.went.contains(&cue) {
                        return None;
                    }
                    self.head = Some(cue);
                }
                let Some(cue) = self.head else {
                    return Some(Vec::new());
                };
                self.went.push(cue);
                self.head = Self::after(cue);
                return Some(if cue == CHAIN {
                    vec![cue, cue + 1]
                } else {
                    vec![cue]
                });
            }
        }
        Some(Vec::new())
    }
}

/// What somebody believes, from what has come to them.
#[derive(Default)]
struct Belief {
    /// The cue drawn as standing by and those before it that hide it still, each with when it
    /// was drawn first and how many acts of their own had been made as it came.
    drawn: Vec<(Option<u128>, Option<u64>, usize)>,
    /// Acts of their own on their way: their number, what, and the answer's `seq`.
    asked: Vec<(usize, Act, Option<u64>)>,
    acts: usize,
    seq: u64,
}

impl Belief {
    /// Until a cue drawn anew is seen, in milliseconds.
    const SEES: u64 = 300;

    fn settle(&mut self) {
        while let Some(at) =
            (self.asked.iter()).position(|(.., seq)| seq.is_some_and(|seq| seq <= self.seq))
        {
            let (nr, act, _) = self.asked.remove(at);
            // Whatever had come before their own move is no surprise after it.
            if !matches!(act, Act::Go(_)) {
                let last = self.drawn.len() - 1;
                let known = self.drawn.iter().rposition(|(.., acts)| *acts < nr);
                self.drawn.drain(..known.unwrap_or(0).min(last));
            }
        }
    }

    /// `None`: nothing stands by for them, and nothing is sent.
    fn go(&self, now: u64) -> Option<Act> {
        if let Some((_, last, _)) = self.asked.last() {
            return Some(Act::Go(match last {
                Act::Move(cue) => Some(*cue),
                _ => None,
            }));
        }
        let seen = |at: &Option<u64>| at.is_some_and(|at| now >= at + Self::SEES);
        let newest_seen = self.drawn.iter().rposition(|(_, at, _)| seen(at));
        let cue = self.drawn[newest_seen.unwrap_or(0)].0;
        cue.map(|cue| Act::Go(Some(cue)))
    }
}

struct Person {
    store: Store,
    belief: Belief,
    link: Option<(GuestLine, GuestFeed)>,
    /// How long the link holds each thing back, at most.
    slow: u64,
    up: VecDeque<(u64, u64, Act, TransportAction)>,
    /// The show's news and the answers: each in its own order, one may overtake the other.
    news: VecDeque<(u64, ServerMessage)>,
    answers: VecDeque<(u64, u64, Option<u64>)>,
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

impl Show {
    fn new(seed: u64, people: usize) -> Self {
        let mut random = Random(seed);
        let dir = tempfile::tempdir().unwrap();
        let mut ws = head_tests::workspace(LIST);
        ws.settings.min_go_interval = 0.0;
        ws.cue_lists[0].cues = cues();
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
                    drawn: vec![(Some(1), Some(0), 0)],
                    ..Belief::default()
                },
                link,
                slow: if n == 0 { 5 } else { random.below(600) },
                up: VecDeque::new(),
                news: VecDeque::new(),
                answers: VecDeque::new(),
            });
        }
        s.take_outbound_tagged();
        for person in &mut all {
            person.store = Store::new(snapshot(&mut s));
            person.belief.seq = person.store.runtime_seq();
        }
        Self {
            s,
            people: all,
            host: Host {
                head: Some(1),
                went: Vec::new(),
            },
            clock,
            now: BEGAN,
            random,
            log: Vec::new(),
            _dir: dir,
        }
    }

    /// Somebody does something: it is on its way from now.
    fn does(&mut self, who: usize, act: Option<Act>) {
        let now = self.now;
        let person = &mut self.people[who];
        let act = match act {
            Some(act) => act,
            None => {
                let sent = person
                    .store
                    .go_as(LIST, false, (now + HALF) as f64 / 1000.0);
                let named = sent.map(|sent| match sent {
                    TransportAction::GoFrom { cue, .. } => Act::Go(Some(number(cue))),
                    TransportAction::Go { .. } => Act::Go(None),
                    other => panic!("{other:?}"),
                });
                assert_eq!(
                    named,
                    person.belief.go(now + HALF),
                    "{who} at {now}: {:#?}",
                    self.log
                );
                match named {
                    Some(act) => act,
                    None => return,
                }
            }
        };
        let list = LIST;
        let action = match act {
            Act::Move(cue) => TransportAction::SetPlayhead {
                list,
                cue: Some(id(cue)),
            },
            Act::Step(true) => TransportAction::PlayheadNext { list },
            Act::Step(false) => TransportAction::PlayheadPrevious { list },
            Act::Go(None) => TransportAction::Go {
                list,
                audition: false,
            },
            Act::Go(Some(cue)) => TransportAction::GoFrom {
                list,
                cue: id(cue),
                audition: false,
                believed: true,
            },
        };
        self.log.push(format!("{now}: {who} {act:?}"));
        let sent = person.store.transport_sent(&action);
        person.belief.acts += 1;
        let nr = person.belief.acts;
        person.belief.asked.push((nr, act, None));
        assert_eq!(sent, nr as u64);
        let at = later(
            &person.up,
            |(at, ..)| *at,
            now,
            person.slow,
            &mut self.random,
        );
        person.up.push_back((at, sent, act, action));
    }

    /// The show computer carries out what has come to it from `who`.
    fn arrives(&mut self, who: usize, sent: u64, act: Act, action: TransportAction) {
        let request = self.s.request_id();
        let message = ClientMessage::Transport {
            id: request,
            action,
        };
        let mut answers = Vec::new();
        match &self.people[who].link {
            None => answers = self.s.send(message),
            Some((line, _)) => {
                line.send(message, Some(self.now - BEGAN)).unwrap();
                self.s.tick();
            }
        }
        let expected = self.host.takes(act);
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
                    } => Some(number(*cue)),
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
                    let at = later(&person.news, |(at, _)| *at, now, slow, random);
                    person.news.push_back((at, message));
                }
            }
        }
        let outcome = answers.into_iter().find_map(|answer| match answer {
            ServerMessage::Result { id, outcome } if id == request => Some(outcome),
            _ => None,
        });
        let seq = match outcome.expect("an answer") {
            Outcome::Ok(ok) => match ok.data {
                Some(ResultData::Transport { seq }) => Some(seq),
                other => panic!("{other:?}"),
            },
            Outcome::Error(e) => {
                assert_eq!(e.code, ErrorCode::AlreadyStarted, "{:#?}", self.log);
                None
            }
        };
        assert_eq!(seq.is_some(), expected.is_some(), "{:#?}", self.log);
        let person = &mut self.people[who];
        let (now, slow) = (self.now, person.slow);
        let at = later(&person.answers, |(at, ..)| *at, now, slow, &mut self.random);
        person.answers.push_back((at, sent, seq));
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
            while let Some((_, sent, act, action)) =
                (self.people[who].up).pop_front_if(|(at, ..)| *at <= self.now)
            {
                self.arrives(who, sent, act, action);
            }
        }
        for person in &mut self.people {
            while let Some((_, sent, seq)) = person.answers.pop_front_if(|(at, ..)| *at <= self.now)
            {
                person.store.transport_answered(sent, seq);
                let asked = &mut person.belief.asked;
                let at = asked
                    .iter()
                    .position(|(nr, ..)| *nr as u64 == sent)
                    .unwrap();
                match seq {
                    Some(seq) => asked[at].2 = Some(seq),
                    None => drop(asked.remove(at)),
                }
                person.belief.settle();
            }
            while let Some((_, message)) = person.news.pop_front_if(|(at, _)| *at <= self.now) {
                let ServerMessage::Runtime { seq, changes } = &message else {
                    panic!("only those are sent");
                };
                for change in changes {
                    if let RuntimeChange::Playhead { cue, by, .. } = change {
                        let belief = &mut person.belief;
                        let theirs = matches!(by, Some(openlab_core::protocol::Mover::Person(_)));
                        if !theirs {
                            belief.drawn.clear();
                        }
                        let drawn = (!theirs).then_some(0);
                        belief.drawn.push((cue.map(number), drawn, belief.acts));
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
                let act = match show.random.below(8) {
                    0 | 1 => Some(Act::Move(1 + u128::from(show.random.below(CUES as u64)))),
                    2 => Some(Act::Step(true)),
                    3 => Some(Act::Step(false)),
                    _ => None,
                };
                show.does(who, act);
            }
            let most = if show.random.below(3) == 0 { 900 } else { 120 };
            let ms = show.random.below(most);
            show.pass(ms);
        }
        show.pass(3_000);
        // Everything has arrived: everybody sees the same, and GO is for it.
        let head = show.host.head;
        for person in &show.people {
            assert_eq!(person.store.playhead(LIST).map(number), head);
            assert_eq!(
                person.belief.go(show.now + HALF),
                head.map(|cue| Act::Go(Some(cue)))
            );
        }
    }
}
