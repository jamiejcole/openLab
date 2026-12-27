// SPDX-License-Identifier: GPL-3.0-or-later

//! Computers on networks the test plays, on a clock it moves. The last one is on the loopback.

use std::collections::VecDeque;
use std::io;

use openlab_core::protocol::PROTOCOL_VERSION;
use openlab_core::{ShowTag, WorkspaceId};

use super::directory::MAX_HEARD;
use super::packet::Said;
use super::*;

const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
/// Of the network cable, and of the wireless network.
const CABLE: u8 = 1;
const WIRELESS: u8 = 2;

type Post = (Vec<u8>, Ipv4Addr);

/// One computer's sockets: what has come for it, and its networks.
#[derive(Default)]
struct Card {
    post: VecDeque<Post>,
    locals: Vec<Local>,
    listens: bool,
    /// How often a socket was opened.
    opened: u32,
    broken: bool,
    /// It opens, and then nothing can be received.
    deaf: bool,
}

/// All the networks there are.
type Air = Arc<Mutex<Vec<Card>>>;

struct Plug(Air, usize);

impl Plug {
    fn card<T>(&self, use_it: impl FnOnce(&mut Card) -> T) -> T {
        use_it(&mut lock(&self.0)[self.1])
    }
}

fn is_near(local: &Local, other: Ipv4Addr) -> bool {
    local.address.octets()[..3] == other.octets()[..3]
}

impl Net for Plug {
    fn locals(&mut self) -> io::Result<Vec<Local>> {
        self.card(|c| match c.broken {
            true => Err(io::Error::other("no socket")),
            false => Ok(c.locals.clone()),
        })
    }

    fn listen(&mut self, on: &[Local]) -> io::Result<()> {
        self.card(|c| {
            c.listens = !on.is_empty();
            c.opened += u32::from(c.listens);
        });
        Ok(())
    }

    fn send(&mut self, from: Ipv4Addr, message: &[u8]) {
        for card in lock(&self.0).iter_mut().filter(|c| c.listens) {
            if card.locals.iter().any(|l| is_near(l, from)) {
                card.post.push_back((message.to_vec(), from));
            }
        }
    }

    fn receive(&mut self, into: &mut [u8], _: Duration) -> io::Result<Option<(usize, Ipv4Addr)>> {
        if self.card(|c| c.deaf) {
            return Err(io::Error::other("nothing can be received"));
        }
        Ok(self.card(|c| c.post.pop_front()).map(|(message, from)| {
            into[..message.len()].copy_from_slice(&message);
            (message.len(), from)
        }))
    }
}

fn local(network: u8, computer: u8) -> Local {
    Local {
        address: Ipv4Addr::new(192, 168, network, computer),
        mask: MASK,
    }
}

fn key(n: u8) -> CollabKey {
    CollabKey::from_hash([n; 32])
}

/// What computer `n` shares: each show's id and name.
fn sharing(n: u8, computer: &str, shows: &[(u128, &str)]) -> Sharing {
    let shows = shows.iter().map(|(id, name)| SharedShow {
        workspace_id: WorkspaceId(uuid::Uuid::from_u128(*id)),
        name: (*name).to_owned(),
    });
    Sharing {
        key: key(n),
        computer: computer.into(),
        port: openlab_core::COLLAB_PORT,
        shows: shows.collect(),
    }
}

struct Scene {
    air: Air,
    computers: Vec<Worker>,
    now: Duration,
    log: crossbeam_channel::Receiver<Inbox>,
    inbox: Sender<Inbox>,
    /// The computers whose connect window is open, and whom each joined before.
    looks: Vec<(usize, Vec<CollabKey>)>,
}

impl Scene {
    /// Computers on the networks given: computer `n` has the address `n + 1` on each.
    fn new(networks: &[&[u8]]) -> Self {
        let (inbox, log) = crossbeam_channel::unbounded();
        let cards = networks.iter().zip(1..).map(|(on, n)| Card {
            locals: on.iter().map(|network| local(*network, n)).collect(),
            ..Card::default()
        });
        let air: Air = Arc::new(Mutex::new(cards.collect()));
        let computers = (0..networks.len())
            .map(|n| Worker::new(Box::new(Plug(air.clone(), n)), inbox.clone()))
            .collect();
        Self {
            air,
            computers,
            now: Duration::from_secs(1000),
            log,
            inbox,
            looks: Vec::new(),
        }
    }

    fn share(&mut self, computer: usize, sharing: Option<Sharing>) {
        self.computers[computer].directory.share(sharing, self.now);
    }

    fn look(&mut self, computer: usize, known: &[CollabKey]) {
        self.looks = vec![(computer, known.to_vec())];
        self.pass(0.0);
    }

    /// Lets time pass, a turn of every computer each tenth of a second.
    fn pass(&mut self, seconds: f64) {
        for _ in 0..=(seconds * 10.0) as u32 {
            for (computer, known) in &self.looks {
                self.computers[*computer].directory.look(known, self.now);
            }
            for computer in &mut self.computers {
                computer.turn(self.now);
            }
            self.now += Duration::from_millis(100);
        }
    }

    fn found(&self, computer: usize) -> Found {
        self.computers[computer].found(self.now)
    }

    /// Each entry's show, computer and address.
    fn names(&self, computer: usize) -> Vec<(String, String, String)> {
        let shows = self.found(computer).0.into_iter();
        shows.map(|s| (s.name, s.computer, s.address)).collect()
    }

    fn put(&self, computer: usize, message: Vec<u8>, from: Ipv4Addr) {
        lock(&self.air)[computer].post.push_back((message, from));
    }

    fn warnings(&self) -> usize {
        self.log.try_iter().count()
    }
}

fn entry(name: &str, computer: &str, address: &str) -> (String, String, String) {
    (name.into(), computer.into(), address.into())
}

/// Flow B. Nothing is said or listened to before a show is shared or a window opened, and what
/// is not shared any more goes at once; a computer that vanishes goes after a while.
#[test]
fn an_entry_goes_at_once_when_sharing_ends_and_after_a_while_when_its_computer_vanishes() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE]]);
    s.pass(1.0);
    assert!(lock(&s.air).iter().all(|c| !c.listens), "no socket is open");
    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet"), (2, "Lear")])));
    s.look(1, &[]);
    s.pass(1.0);
    let hamlet = entry("Hamlet", "Booth", "192.168.1.1");
    let lear = entry("Lear", "Booth", "192.168.1.1");
    assert_eq!(s.names(1), [hamlet.clone(), lear]);

    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    s.pass(0.2);
    assert_eq!(s.names(1), [hamlet]);
    s.share(0, None);
    s.pass(0.2);
    assert_eq!(s.names(1), []);
    assert!(!lock(&s.air)[0].listens, "its socket is closed again");

    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    s.pass(60.0);
    assert_eq!(s.names(1).len(), 1, "it stays for as long as it answers");
    s.computers.remove(0);
    s.looks[0].0 = 0;
    s.pass(10.0);
    assert_eq!(s.names(0).len(), 1);
    s.pass(25.0);
    assert_eq!(s.found(0), (vec![], FindState::NothingFound));
    // The window closed: nothing is kept or listened to.
    s.looks.clear();
    s.pass(6.0);
    assert!(!lock(&s.air)[1].listens);
}

/// The user presses Refresh: the network is asked in that moment, and a computer that vanished
/// goes in seconds, while one that answers stays.
#[test]
fn looking_again_asks_at_once_and_drops_who_does_not_answer() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE], &[CABLE]]);
    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    s.share(1, Some(sharing(2, "Stage", &[(2, "Lear")])));
    s.look(2, &[]);
    // Between two questions of the search, which are seconds apart by now.
    s.pass(9.5);
    assert_eq!(s.names(2).len(), 2);
    // The booth's plug is pulled: it says nothing, and what it hears stays unread.
    s.computers[0] = Worker::new(Box::new(Plug(s.air.clone(), 0)), s.inbox.clone());
    let heard = |s: &Scene| lock(&s.air)[0].post.len();
    let before = heard(&s);
    s.pass(0.5);
    assert_eq!(heard(&s), before, "nothing was due");
    let now = s.now;
    s.computers[2].look_again(now);
    s.pass(0.0);
    assert!(heard(&s) > before, "asked at once");
    assert_eq!(lock(&s.air)[2].opened, 2, "over a socket of its own");
    s.pass(5.0);
    assert_eq!(s.names(2), [entry("Lear", "Stage", "192.168.1.2")]);

    // With nothing found it says that it looks, and again that there is none.
    s.share(1, None);
    s.pass(1.0);
    assert_eq!(s.found(2), (vec![], FindState::NothingFound));
    let now = s.now;
    s.computers[2].look_again(now);
    assert_eq!(s.found(2), (vec![], FindState::Looking));
    s.pass(6.0);
    assert_eq!(s.found(2), (vec![], FindState::NothingFound));
}

/// Quitting takes the announcements back.
#[test]
fn an_engine_that_quits_takes_its_shows_with_it() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE]]);
    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    s.look(1, &[]);
    s.pass(1.0);
    assert_eq!(s.names(1).len(), 1);
    let now = s.now;
    s.computers[0].farewell(now);
    s.computers[1].turn(now);
    assert_eq!(s.names(1), []);
}

/// Flow C. The computers and addresses tell shows of one name apart, else a number does; ones
/// own are left out.
#[test]
fn shows_of_one_name_can_be_told_apart_and_ones_own_are_not_listed() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE], &[CABLE]]);
    s.share(
        0,
        Some(sharing(1, "Booth", &[(1, "Hamlet"), (2, "Hamlet")])),
    );
    s.share(1, Some(sharing(2, "Stage", &[(1, "Hamlet")])));
    s.share(2, Some(sharing(3, "Laptop", &[(9, "Mine")])));
    s.look(2, &[]);
    s.pass(3.0);
    let booth = "192.168.1.1";
    let all = [
        entry("Hamlet", "Booth", booth),
        entry("Hamlet (2)", "Booth", booth),
        entry("Hamlet", "Stage", "192.168.1.2"),
    ];
    assert_eq!(s.names(2), all);
}

/// Flow D. A computer joined before is known by its key, whatever it is called and wherever it
/// is now; one that only takes its name is not.
#[test]
fn a_computer_joined_before_is_known_by_its_key_and_never_by_its_name() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE], &[CABLE]]);
    s.share(0, Some(sharing(1, "Renamed", &[(1, "Hamlet")])));
    s.share(1, Some(sharing(2, "Booth", &[(1, "Hamlet")])));
    s.look(2, &[key(1)]);
    s.pass(1.0);
    let known = |s: &Scene| -> Vec<_> {
        let shows = s.found(2).0.into_iter();
        shows.map(|f| (f.computer, f.known)).collect()
    };
    assert_eq!(
        known(&s),
        [("Booth".into(), false), ("Renamed".into(), true)]
    );
    // Forgotten in the window: the entry follows.
    s.look(2, &[]);
    assert_eq!(
        known(&s),
        [("Booth".into(), false), ("Renamed".into(), false)]
    );
}

/// Whoever repeats what a known computer says, or says it under another name, before that one is
/// heard, has an entry beside it: the genuine one is still there to be chosen.
#[test]
fn a_repeated_announcement_never_hides_the_genuine_one() {
    for (computer, port) in [("Booth", 53100), ("Stage", 53999)] {
        let mut s = Scene::new(&[&[CABLE], &[CABLE]]);
        s.look(1, &[key(1)]);
        let copy = Said {
            tag: tag_of(&key(1), WorkspaceId(uuid::Uuid::from_u128(1))),
            name: "Hamlet".into(),
            computer: computer.into(),
            port,
            ..said(0, PROTOCOL_VERSION)
        };
        s.put(1, answer(&copy, HERE), HERE);
        s.pass(0.1);
        assert_eq!(s.names(1).len(), 1);
        s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
        s.pass(1.0);
        assert_eq!(s.names(1).len(), 2);
        assert!(
            s.names(1)
                .contains(&entry("Hamlet", "Booth", "192.168.1.1"))
        );
    }
}

/// Flow E.
#[test]
fn a_show_of_another_version_is_listed_as_such() {
    let mut s = Scene::new(&[&[CABLE]]);
    s.look(0, &[]);
    s.put(0, answer(&said(1, PROTOCOL_VERSION + 1), HERE), HERE);
    s.pass(0.1);
    assert!(s.found(0).0[0].other_version);
}

/// Flow F. With a cable and a wireless network a show is listed at both addresses, and at the one
/// that is left; with no network there is none, and that is said.
#[test]
fn the_list_follows_the_networks() {
    let mut s = Scene::new(&[&[CABLE, WIRELESS], &[CABLE, WIRELESS]]);
    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    s.look(1, &[]);
    s.pass(1.0);
    let [cable, wireless] =
        ["192.168.1.1", "192.168.2.1"].map(|address| entry("Hamlet", "Booth", address));
    assert_eq!(s.names(1), [cable, wireless.clone()]);
    lock(&s.air)[1].locals = vec![local(WIRELESS, 2)];
    s.pass(4.0);
    assert_eq!(s.names(1), [wireless]);
    lock(&s.air)[1].locals.clear();
    s.pass(4.0);
    assert_eq!(s.found(1), (vec![], FindState::NoNetwork));
    lock(&s.air)[1].locals = vec![local(CABLE, 2)];
    s.pass(4.0);
    assert_eq!(s.names(1), [entry("Hamlet", "Booth", "192.168.1.1")]);
    assert_eq!(s.warnings(), 0);
}

/// Flow G. Nothing answers, whether there is no show or the system keeps it out.
#[test]
fn a_search_without_an_answer_says_so_after_some_seconds() {
    let mut s = Scene::new(&[&[CABLE]]);
    s.look(0, &[]);
    s.pass(3.0);
    assert_eq!(s.found(0), (vec![], FindState::Looking));
    s.pass(3.0);
    assert_eq!(s.found(0), (vec![], FindState::NothingFound));
}

/// A network that cannot be had, or that opens and gives nothing, is said once in the log for as
/// long as that lasts, and works again by itself.
#[test]
fn a_network_that_fails_is_said_once_and_tried_again() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE]]);
    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    s.look(1, &[]);
    for fail in [
        (|card, on| card.broken = on) as fn(&mut Card, bool),
        |card, on| card.deaf = on,
    ] {
        fail(&mut lock(&s.air)[1], true);
        s.pass(600.0);
        assert_eq!(s.found(1), (vec![], FindState::Unavailable));
        assert_eq!(s.warnings(), 1);
        fail(&mut lock(&s.air)[1], false);
        s.pass(6.0);
        assert_eq!(s.names(1).len(), 1);
        assert_eq!(s.warnings(), 0);
    }
}

/// An address on the network of the computers here.
const HERE: Ipv4Addr = Ipv4Addr::new(192, 168, CABLE, 77);

fn said(n: u32, protocol: u32) -> Said {
    let mut tag = [0; ShowTag::BYTES];
    tag[..4].copy_from_slice(&n.to_be_bytes());
    Said {
        tag: ShowTag::from_bytes(tag),
        name: format!("Show {n}"),
        computer: "Stranger".into(),
        port: 53100,
        protocol,
        life: Duration::from_secs(u32::MAX.into()),
    }
}

/// A network that never stops: each message another show, from ever other addresses.
struct Flood {
    sent: u32,
    read: Arc<Mutex<u32>>,
}

impl Net for Flood {
    fn locals(&mut self) -> io::Result<Vec<Local>> {
        Ok(vec![local(CABLE, 1)])
    }
    fn listen(&mut self, _: &[Local]) -> io::Result<()> {
        Ok(())
    }
    fn send(&mut self, _: Ipv4Addr, _: &[u8]) {}
    fn receive(&mut self, into: &mut [u8], _: Duration) -> io::Result<Option<(usize, Ipv4Addr)>> {
        self.sent += 1;
        *lock(&self.read) += 1;
        let from = Ipv4Addr::new(192, 168, CABLE, self.sent.to_be_bytes()[3]);
        let message = answer(&said(self.sent, PROTOCOL_VERSION), from);
        into[..message.len()].copy_from_slice(&message);
        Ok(Some((message.len(), from)))
    }
}

/// However much is announced, a turn ends, only so many messages are read in a second and only
/// so many kept, none of them for ever; a computer joined before still finds its place.
#[test]
fn a_flood_of_announcements_costs_a_bounded_amount_of_memory_and_time() {
    let mut s = Scene::new(&[&[CABLE]]);
    let read = Arc::new(Mutex::new(0));
    let flood = Flood {
        sent: 0,
        read: read.clone(),
    };
    s.computers[0] = Worker::new(Box::new(flood), s.inbox.clone());
    s.look(0, &[key(1)]);
    s.pass(20.0);
    // A tenth of a second's worth at once, then 667 a second.
    assert!(*lock(&read) <= 14_200, "{} read", *lock(&read));
    let directory = &mut s.computers[0].directory;
    assert_eq!(directory.held(), MAX_HEARD);
    let known = Said {
        tag: tag_of(&key(1), WorkspaceId(uuid::Uuid::from_u128(1))),
        name: "Hamlet".into(),
        ..said(0, PROTOCOL_VERSION)
    };
    directory.take(packet::Packet::Says(known), HERE, s.now);
    assert_eq!(directory.held(), MAX_HEARD);
    let known: Vec<_> = s.found(0).0.into_iter().filter(|f| f.known).collect();
    assert_eq!(known.len(), 1);

    // One address alone gets few places, and a message from another network none.
    let mut s = Scene::new(&[&[CABLE]]);
    s.look(0, &[]);
    for n in 0..40 {
        s.put(0, answer(&said(n, PROTOCOL_VERSION), HERE), HERE);
        let far = Ipv4Addr::new(203, 0, 113, 9);
        s.put(0, answer(&said(1000 + n, PROTOCOL_VERSION), far), far);
    }
    s.pass(1.0);
    assert_eq!(s.computers[0].directory.held(), 16);
    // However long it says it holds, it goes when it is not said again.
    s.pass(31.0);
    assert_eq!(s.computers[0].directory.held(), 0);
}

/// However many ask, the shows are said once a second.
#[test]
fn a_flood_of_questions_gets_one_answer_a_second() {
    let mut s = Scene::new(&[&[CABLE], &[CABLE]]);
    s.share(0, Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    lock(&s.air)[1].listens = true;
    let mut answers = 0;
    for _ in 0..100 {
        for _ in 0..50 {
            s.put(0, question(), HERE);
        }
        let now = s.now;
        s.computers[0].turn(now);
        s.now += Duration::from_millis(100);
        answers += lock(&s.air)[1].post.drain(..).count();
    }
    assert!((9..=11).contains(&answers), "{answers} answers in 10 s");
}

struct Faulty;

impl Net for Faulty {
    fn locals(&mut self) -> io::Result<Vec<Local>> {
        panic!("a fault in the network")
    }
    fn listen(&mut self, _: &[Local]) -> io::Result<()> {
        Ok(())
    }
    fn send(&mut self, _: Ipv4Addr, _: &[u8]) {}
    fn receive(&mut self, _: &mut [u8], _: Duration) -> io::Result<Option<(usize, Ipv4Addr)>> {
        Ok(None)
    }
}

/// A fault ends the search alone: whoever asks is told, the log has one line, and it is not
/// started over and over.
#[test]
fn a_fault_ends_the_search_alone_with_one_line_in_the_log() {
    let (inbox, log) = crossbeam_channel::unbounded();
    let started = Arc::new(Mutex::new(0));
    let starts = started.clone();
    let clock: Clock = Arc::new(|| Duration::ZERO);
    let finder = Finder::on(inbox, clock, move || {
        *lock(&starts) += 1;
        Box::new(Faulty)
    });
    let guard = std::time::Duration::from_secs(60);
    finder.look(vec![], false);
    let line = log.recv_timeout(guard).unwrap();
    assert!(matches!(line, Inbox::Log { message, .. } if message.contains("by address")));
    for _ in 0..100 {
        finder.share(Some(sharing(1, "Booth", &[(1, "Hamlet")])));
        lock(&finder.threads).threads.finish(guard);
        lock(&finder.threads).threads = BoundedThreads::new();
    }
    assert_eq!(*lock(&started), MOST_FAULTS);
    assert_eq!(finder.look(vec![], false).1, FindState::Unavailable);
    finder.stop(guard);
    assert_eq!(log.try_iter().count(), 0);
}

/// Two finders with real sockets, on this computer alone.
#[test]
#[cfg(feature = "test-support")]
fn a_show_is_found_over_the_loopback_and_goes_when_its_finder_stops() {
    // A port nobody has now: the finders share it.
    let free = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let (inbox, log) = crossbeam_channel::unbounded();
    let [booth, laptop] = [(); 2].map(|()| Finder::new(inbox.clone(), Lan::loopback(port)));
    booth.share(Some(sharing(1, "Booth", &[(1, "Hamlet")])));
    let until = |count: usize| {
        // The wait for a log line, which none is written of, gives the threads their turns.
        for _ in 0..3_000 {
            let shows = laptop.look(vec![key(1)], false).0;
            if shows.len() == count {
                return shows;
            }
            let line = log.recv_timeout(Duration::from_millis(20));
            assert!(line.is_err(), "{line:?}");
        }
        panic!("never {count} shows");
    };
    let [show] = &until(1)[..] else { panic!() };
    assert_eq!((show.name.as_str(), show.known), ("Hamlet", true));
    assert_eq!(show.address, "127.0.0.1");
    booth.stop(Duration::from_secs(60));
    until(0);
    laptop.stop(Duration::from_secs(60));
    assert_eq!(log.try_iter().count(), 0);
}
