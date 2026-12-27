// SPDX-License-Identifier: GPL-3.0-or-later

//! What strangers may cost the show computer before it knows who they are: how many connections
//! wait at the door, how many handshakes are begun, and how many codes one network may guess.
//! Pure: the caller says from where and when.
//!
//! Who somebody is shows only at the end of a handshake. So a full door never turns a newcomer
//! away for those who say nothing: they give way. And an address a known computer has joined
//! from keeps an allowance no stranger can use up.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

/// Connections that have not said who they are: in all, from one IPv6 network, from one address.
pub(super) const MAX_WAITING: usize = 48;
pub(super) const MAX_WAITING_PER_NET: usize = 24;
pub(super) const MAX_WAITING_PER_ADDRESS: usize = 8;
/// Addresses remembered for having joined.
const MAX_KNOWN: usize = 64;
/// Addresses whose allowance is remembered; those with all of it left are forgotten first.
const MAX_TRACKED: usize = 1024;
/// An address that has not tried for this long is a newcomer: it has an allowance beside the
/// other strangers', which those that try again and again cannot use up.
const NEWCOMER_AFTER: Duration = Duration::from_secs(10);
/// Wrong codes from one IPv6 network in [`GUESS_WINDOW`]: half of what is allowed to everybody
/// (`osc::GLOBAL_MAX_FAILURES`), so one network cannot use that up and lock IPv4 as well.
pub(super) const MAX_GUESSES_PER_NET: u32 = 25;
pub(super) const GUESS_WINDOW: Duration = Duration::from_secs(60);

/// The IPv6 /64 an address is in; `None` for IPv4. A whole LAN shares one, and one computer may
/// call from any address of it: so it has limits of its own, wider than an address's.
fn net_of(from: IpAddr) -> Option<u64> {
    match from {
        // The upper half.
        IpAddr::V6(v6) => u64::try_from(v6.to_bits() >> 64).ok(),
        IpAddr::V4(_) => None,
    }
}

/// An allowance: `burst` at once, then `per_second`.
#[derive(Clone, Copy, Debug)]
pub struct Rate {
    pub burst: f64,
    pub per_second: f64,
}

/// Handshakes begun. Each costs a signature and a key exchange, well under a millisecond, so all
/// strangers together get about a sixtieth of one core.
#[derive(Clone, Copy, Debug)]
pub struct HandshakeRates {
    pub per_address: Rate,
    pub per_net: Rate,
    /// All addresses no known computer has joined from.
    pub strangers: Rate,
    /// Those of them that have not tried for [`NEWCOMER_AFTER`], once that is used up.
    pub newcomers: Rate,
}

impl Default for HandshakeRates {
    fn default() -> Self {
        let rate = |burst, per_second| Rate { burst, per_second };
        Self {
            per_address: rate(8.0, 1.0),
            per_net: rate(12.0, 5.0),
            strangers: rate(20.0, 20.0),
            newcomers: rate(10.0, 10.0),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    left: f64,
    at: Duration,
}

impl Bucket {
    /// `was` as it is `now`; a new one is full.
    fn refilled(was: Option<&Self>, rate: Rate, now: Duration) -> Self {
        let left = was.map_or(rate.burst, |b| {
            let earned = now.saturating_sub(b.at).as_secs_f64() * rate.per_second;
            (b.left + earned).min(rate.burst)
        });
        Self { left, at: now }
    }
}

struct Waiting {
    id: u64,
    from: IpAddr,
    leave: Arc<Notify>,
}

/// A place at the door. `leave` is notified when somebody else needs it.
#[derive(Debug)]
pub(super) struct Entry {
    pub id: u64,
    pub leave: Arc<Notify>,
}

pub(super) struct Door {
    rates: HandshakeRates,
    /// Oldest first.
    waiting: Vec<Waiting>,
    known: VecDeque<IpAddr>,
    addresses: HashMap<IpAddr, Bucket>,
    nets: HashMap<u64, Bucket>,
    strangers: Option<Bucket>,
    newcomers: Option<Bucket>,
    /// Places given so far, which is handshakes begun.
    entered: u64,
}

impl Door {
    pub fn new(rates: HandshakeRates) -> Self {
        Self {
            rates,
            waiting: Vec::new(),
            known: VecDeque::new(),
            addresses: HashMap::new(),
            nets: HashMap::new(),
            strangers: None,
            newcomers: None,
            entered: 0,
        }
    }

    /// Somebody connected from `from` (IPv4 written as IPv4). `Err`: close it, and why.
    pub fn enter(&mut self, from: IpAddr, now: Duration) -> Result<Entry, &'static str> {
        let known = self.known.contains(&from);
        self.allow(from, known, now)?;
        self.make_room(from, known)?;
        self.entered += 1;
        let (id, leave) = (self.entered, Arc::new(Notify::new()));
        self.waiting.push(Waiting {
            id,
            from,
            leave: leave.clone(),
        });
        Ok(Entry { id, leave })
    }

    fn allow(&mut self, from: IpAddr, known: bool, now: Duration) -> Result<(), &'static str> {
        const TOO_FAST: &str = "connected too often";
        let rates = self.rates;
        let last = self.addresses.get(&from);
        let newcomer = last.is_none_or(|b| now.saturating_sub(b.at) >= NEWCOMER_AFTER);
        let mut own = Bucket::refilled(last, rates.per_address, now);
        // Also when it is refused: it has tried.
        remember(&mut self.addresses, from, own, rates.per_address, now);
        if own.left < 1.0 {
            return Err(TOO_FAST);
        }
        own.left -= 1.0;
        if !known {
            let net = net_of(from).map(|net| {
                (
                    net,
                    Bucket::refilled(self.nets.get(&net), rates.per_net, now),
                )
            });
            let (mut place, mut rate) = (&mut self.strangers, rates.strangers);
            let used_up = |b: &Option<Bucket>| Bucket::refilled(b.as_ref(), rate, now).left < 1.0;
            if newcomer && used_up(place) {
                (place, rate) = (&mut self.newcomers, rates.newcomers);
            }
            let mut all = Bucket::refilled(place.as_ref(), rate, now);
            if all.left < 1.0 || net.is_some_and(|(_, bucket)| bucket.left < 1.0) {
                return Err(TOO_FAST);
            }
            all.left -= 1.0;
            *place = Some(all);
            if let Some((net, mut bucket)) = net {
                bucket.left -= 1.0;
                remember(&mut self.nets, net, bucket, rates.per_net, now);
            }
        }
        remember(&mut self.addresses, from, own, rates.per_address, now);
        Ok(())
    }

    /// Sends away whoever has to go for a newcomer: the oldest of its own address, else a
    /// stranger from the address with the most places, the oldest of those.
    fn make_room(&mut self, from: IpAddr, known: bool) -> Result<(), &'static str> {
        let count =
            |is: &dyn Fn(IpAddr) -> bool| self.waiting.iter().filter(|w| is(w.from)).count();
        let net = net_of(from);
        let goes = if count(&|a| a == from) >= MAX_WAITING_PER_ADDRESS {
            self.waiting.iter().position(|w| w.from == from)
        } else if !known && net.is_some() && count(&|a| net_of(a) == net) >= MAX_WAITING_PER_NET {
            self.crowding(|a| net_of(a) == net)
        } else if self.waiting.len() >= MAX_WAITING {
            self.crowding(|_| true)
        } else {
            return Ok(());
        };
        // Only known computers are waiting: a stranger waits its turn.
        let goes = goes.ok_or("found every place at the door taken")?;
        self.waiting.remove(goes).leave.notify_one();
        Ok(())
    }

    fn crowding(&self, among: impl Fn(IpAddr) -> bool) -> Option<usize> {
        let places = |from| self.waiting.iter().filter(|w| w.from == from).count();
        self.waiting
            .iter()
            .enumerate()
            .filter(|(_, w)| among(w.from) && !self.known.contains(&w.from))
            // The first of equals is the oldest.
            .max_by_key(|(i, w)| (places(w.from), std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
    }

    pub fn left(&mut self, id: u64) {
        self.waiting.retain(|w| w.id != id);
    }

    /// A known computer joined from here.
    pub fn joined(&mut self, from: IpAddr) {
        self.known.retain(|a| *a != from);
        self.known.push_front(from);
        self.known.truncate(MAX_KNOWN);
    }

    #[cfg(test)]
    pub fn entered(&self) -> u64 {
        self.entered
    }
}

/// Keeps a bucket. In a full table those that have refilled say nothing and go first, then all:
/// a table that full means addresses made up by the thousand, which their network's and the
/// strangers' allowance hold.
fn remember<K: Eq + std::hash::Hash>(
    table: &mut HashMap<K, Bucket>,
    key: K,
    bucket: Bucket,
    rate: Rate,
    now: Duration,
) {
    if table.len() >= MAX_TRACKED && !table.contains_key(&key) {
        table.retain(|_, b| Bucket::refilled(Some(b), rate, now).left < rate.burst);
        if table.len() >= MAX_TRACKED {
            table.clear();
        }
    }
    table.insert(key, bucket);
}

/// Wrong codes by IPv6 network, beside the limits for an address and for everybody.
#[derive(Debug, Default)]
pub(super) struct NetGuesses(HashMap<u64, (Duration, u32)>);

impl NetGuesses {
    pub fn locked(&self, from: IpAddr, now: Duration) -> bool {
        net_of(from)
            .and_then(|net| self.0.get(&net))
            .is_some_and(|(since, wrong)| {
                *wrong >= MAX_GUESSES_PER_NET && now.saturating_sub(*since) < GUESS_WINDOW
            })
    }

    /// Takes back a guess that was counted before it proved right.
    pub fn forgive(&mut self, from: IpAddr) {
        if let Some((_, wrong)) = net_of(from).and_then(|net| self.0.get_mut(&net)) {
            *wrong = wrong.saturating_sub(1);
        }
    }

    /// Bounded by the limit for everybody: past it no guess is looked at, so none is counted.
    pub fn wrong(&mut self, from: IpAddr, now: Duration) {
        self.0
            .retain(|_, (since, _)| now.saturating_sub(*since) < GUESS_WINDOW);
        if let Some(net) = net_of(from) {
            let entry = self.0.entry(net).or_insert((now, 0));
            entry.1 = entry.1.saturating_add(1);
        }
    }
}

/// For tests of something else.
#[cfg(test)]
pub(super) const UNPACED: HandshakeRates = {
    let free = Rate {
        burst: 1e9,
        per_second: 0.0,
    };
    HandshakeRates {
        per_address: free,
        per_net: free,
        strangers: free,
        newcomers: free,
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Duration = Duration::ZERO;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    /// Whether `entry` was told to leave.
    fn gone(entry: &Entry) -> bool {
        use std::task::{Context, Waker};
        let mut told = std::pin::pin!(entry.leave.notified());
        let mut cx = Context::from_waker(Waker::noop());
        told.as_mut().poll(&mut cx).is_ready()
    }

    #[test]
    fn a_silent_crowd_gives_way_and_its_own_oldest_goes_first() {
        let mut door = Door::new(UNPACED);
        let neighbour: Vec<_> = (0..MAX_WAITING_PER_ADDRESS)
            .map(|_| door.enter(ip("fe80::1"), NOW).unwrap())
            .collect();
        // Another computer of the same network is not touched by them, nor they by it.
        let anna = door.enter(ip("fe80::2"), NOW).unwrap();
        assert!(!neighbour.iter().any(gone));
        door.enter(ip("fe80::1"), NOW).unwrap();
        assert_eq!(neighbour.iter().map(gone).filter(|g| *g).count(), 1);
        assert!(!gone(&anna));

        // One network full, then the whole door: the largest crowd pays, never the newcomer.
        for n in 0..500 {
            door.enter(ip(&format!("fe80::1:{:x}", n % 5)), NOW)
                .unwrap();
            assert!(door.waiting.len() <= MAX_WAITING_PER_NET);
        }
        assert!(!gone(&anna));
        for n in 0..500 {
            let from = format!("10.0.0.{}", n % 7);
            door.enter(ip(&from), NOW).unwrap();
            assert!(door.waiting.len() <= MAX_WAITING);
        }
        assert!(!gone(&anna));
    }

    #[test]
    fn a_place_of_a_known_computer_is_not_given_away() {
        let mut door = Door::new(UNPACED);
        door.joined(ip("fe80::2"));
        let anna = door.enter(ip("fe80::2"), NOW).unwrap();
        for n in 0..=255 {
            door.enter(ip(&format!("fe80::1:{n:x}")), NOW).unwrap();
            door.enter(ip(&format!("10.0.0.{n}")), NOW).unwrap();
        }
        assert!(!gone(&anna));
        door.left(anna.id);
        assert!(door.waiting.iter().all(|w| w.id != anna.id));
    }

    /// Strangers that loop begin only so many handshakes, however many they are, and leave a
    /// known computer's allowance alone.
    #[test]
    fn handshakes_are_begun_at_a_bounded_rate() {
        let mut door = Door::new(HandshakeRates::default());
        door.joined(ip("fe80::2"));
        let one = ip("10.0.0.1");
        assert_eq!((0..100).filter(|_| door.enter(one, NOW).is_ok()).count(), 8);
        let v6 = (0..100).filter(|n| door.enter(ip(&format!("fe80::1:{n:x}")), NOW).is_ok());
        assert_eq!(v6.count(), 12, "one network");
        let more = (0..100).filter(|n| door.enter(ip(&format!("10.0.1.{n}")), NOW).is_ok());
        assert_eq!(more.count(), 10, "20 in all, and 10 who had not tried");
        assert!(door.enter(ip("fe80::2"), NOW).is_ok(), "known");

        // For ten minutes, a hundred thousand tries from ten thousand addresses.
        let before = door.entered();
        for n in 0..100_000u32 {
            let from = IpAddr::V4(std::net::Ipv4Addr::from(0x0a01_0000 + n % 10_000));
            let _ = door.enter(from, Duration::from_millis(u64::from(n) * 6));
            assert!(door.addresses.len() <= MAX_TRACKED);
        }
        assert!(door.entered() - before <= 30 * 601);
        assert!(door.enter(ip("fe80::2"), Duration::from_secs(600)).is_ok());
    }

    /// Fifty addresses that try without a pause for an hour never keep out a computer that has
    /// not joined from its address yet and tries every half a minute, as one whose show computer
    /// was started again does.
    #[test]
    fn a_flood_of_strangers_shuts_out_no_computer_that_tries_now_and_then() {
        let mut door = Door::new(HandshakeRates::default());
        for tenth in 0..36_000u64 {
            let now = Duration::from_millis(tenth * 100);
            for n in 0..50 {
                let _ = door.enter(ip(&format!("10.0.0.{n}")), now);
            }
            if tenth % 300 == 299 {
                assert!(door.enter(ip("10.0.1.1"), now).is_ok(), "at {now:?}");
            }
        }
    }

    #[test]
    fn a_network_that_guesses_is_stopped_before_it_stops_everybody() {
        let mut guesses = NetGuesses::default();
        for n in 0..MAX_GUESSES_PER_NET {
            assert!(!guesses.locked(ip("fe80::ffff"), NOW));
            guesses.wrong(ip(&format!("fe80::{n:x}")), NOW);
            guesses.wrong(ip("10.0.0.1"), NOW);
        }
        assert!(guesses.locked(ip("fe80::ffff"), NOW));
        assert!(!guesses.locked(ip("2001:db8::1"), NOW));
        assert!(
            !guesses.locked(ip("10.0.0.1"), NOW),
            "IPv4 has no such limit"
        );
        assert!(!guesses.locked(ip("fe80::ffff"), GUESS_WINDOW));
        const { assert!(MAX_GUESSES_PER_NET < crate::osc::GLOBAL_MAX_FAILURES) };
    }
}
