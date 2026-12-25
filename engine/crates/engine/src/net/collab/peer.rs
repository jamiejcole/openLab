// SPDX-License-Identifier: GPL-3.0-or-later

//! The show computer as a joined computer's engine hears it: the link's own frames are dealt with
//! here, its messages put together, what it may send in a second bounded, its clock followed.

use std::collections::VecDeque;
use std::time::Duration;

use openlab_core::GuestRights;
use openlab_core::protocol::{ServerMessage, decode_server};
use tokio::time::{Instant, sleep_until};

use super::link::Ended;
use super::wire::{FromGuest, FromHost, Parts, WireError};
use super::wires::{Moved, Wires};

/// What the show computer may send in a second, on average, and at once: two of the longest
/// snapshots. Past it the link is read more slowly, which holds back a computer that floods it
/// and is not noticed otherwise.
const BYTES_PER_SECOND: u64 = 8 * 1024 * 1024;
const BYTES_AT_ONCE: u64 = 64 * 1024 * 1024;
/// What acting on it for a microsecond costs: three times what is earned in one, so that the
/// whole takes a quarter of a processor at most for long.
const WORK_COST: u64 = 3 * BYTES_PER_SECOND / 1_000_000;
/// The longest rest from reading. One message costs less, and the show computer waits longer for
/// the answer to a ping: work that seems to have taken hours, as the machine slept, costs no more.
const MAX_REST: Duration = Duration::from_secs(10);
/// What a frame and a message cost beside their bytes, so that small ones are bounded too.
const FRAME_COST: u64 = 1024;
const MESSAGE_COST: u64 = 3 * 1024;
/// Answers to pings that wait to be sent.
const MAX_PONGS: usize = 16;
/// Taken off every time told to the show computer: a time that is a moment ahead of its clock
/// would be no time at all to it.
const CLOCK_MARGIN_MS: u64 = 20;
/// Pings the clock is told by.
const PINGS_KEPT: usize = 3;

/// The show computer's clock, as its pings tell it. A ping takes a while to arrive, so what is
/// told is behind that clock, never ahead: what is asked for here looks a little older there than
/// it is.
#[derive(Debug, Default)]
pub(super) struct HostTime {
    /// What it said, and when that arrived.
    said: VecDeque<(u64, Instant)>,
}

impl HostTime {
    fn heard(&mut self, clock_ms: u64, at: Instant) {
        self.said.push_back((clock_ms, at));
        while self.said.len() > PINGS_KEPT {
            self.said.pop_front();
        }
    }

    /// `at` on its clock; `None`: it has not said the time yet.
    pub(super) fn date(&self, at: Instant) -> Option<u64> {
        let millis = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let by = |(clock, heard): &(u64, Instant)| {
            let later = millis(at.saturating_duration_since(*heard));
            let earlier = millis(heard.saturating_duration_since(at));
            clock.saturating_add(later).saturating_sub(earlier)
        };
        // The one that was held up least.
        let best = self.said.iter().map(by).max()?;
        Some(best.saturating_sub(CLOCK_MARGIN_MS))
    }
}

/// How much more may be read now.
#[derive(Debug)]
struct Allowance {
    left: u64,
    /// Earned until then: ahead of the clock while more was read than that.
    at: Instant,
}

impl Allowance {
    /// Something of `cost` was read: until when to read nothing more.
    fn take(&mut self, cost: u64, now: Instant) -> Option<Instant> {
        let since = now.saturating_duration_since(self.at).as_micros();
        let earned = u64::try_from(since)
            .unwrap_or(u64::MAX)
            .saturating_mul(BYTES_PER_SECOND)
            / 1_000_000;
        if earned > 0 {
            self.left = self.left.saturating_add(earned).min(BYTES_AT_ONCE);
            self.at = now;
        }
        if let Some(left) = self.left.checked_sub(cost) {
            self.left = left;
            return None;
        }
        let owed = cost - self.left;
        self.left = 0;
        let rest = Duration::from_micros(owed.saturating_mul(1_000_000) / BYTES_PER_SECOND);
        // Paid with the time until then, after what is still owed.
        let until = |from: Instant, rest| from.checked_add(rest).unwrap_or(from);
        self.at = until(self.at.max(now), rest).min(until(now, MAX_REST));
        Some(self.at)
    }
}

pub(super) enum Said {
    /// There is room for a part ([`Peer::room`]).
    Room,
    Rights(GuestRights),
    /// Its operator is asked whether to let this computer in.
    Asked,
    /// A message, and its length.
    Message(Box<ServerMessage>, usize),
}

pub(super) struct Peer {
    wires: Wires,
    parts: Parts,
    pongs: VecDeque<Vec<u8>>,
    allowance: Allowance,
    pub(super) time: HostTime,
    /// When it was last heard, and for how long it may be silent.
    heard: Instant,
    silence: Duration,
}

impl Peer {
    pub(super) fn new(wires: Wires, silence: Duration) -> Self {
        let now = Instant::now();
        Self {
            wires,
            parts: Parts::of_host(),
            pongs: VecDeque::new(),
            allowance: Allowance {
                left: BYTES_AT_ONCE,
                at: now,
            },
            time: HostTime::default(),
            heard: now,
            silence,
        }
    }

    /// Acting on what it said took this long.
    pub(super) fn cost(&mut self, work: Duration) {
        let micros = u64::try_from(work.as_micros()).unwrap_or(u64::MAX);
        self.charge(micros.saturating_mul(WORK_COST), Instant::now());
    }

    fn charge(&mut self, cost: u64, now: Instant) {
        if let Some(until) = self.allowance.take(cost, now) {
            self.wires.rest_until(until);
            // It is not silent while it is not read.
            self.heard = until;
        }
    }

    pub(super) fn room(&self) -> bool {
        self.wires.room() && self.pongs.is_empty()
    }

    pub(super) fn put(&mut self, frame: &FromGuest) {
        self.wires.put(frame.encode());
    }

    /// Leaves, saying so.
    pub(super) async fn leave(mut self) {
        let _ = self.wires.end(Some(FromGuest::Bye.encode())).await;
    }

    /// Sends what was put and reads, until there is something to act on. Dropped, it loses
    /// nothing.
    pub(super) async fn next(&mut self) -> Result<Said, Ended> {
        loop {
            if self.wires.room()
                && let Some(pong) = self.pongs.pop_front()
            {
                self.wires.put(pong);
            }
            let moved = tokio::select! {
                // First, so that a late look at the clock ends no link that is heard.
                biased;
                moved = self.wires.next() => moved.map_err(Ended::Lost)?,
                () = sleep_until(self.heard + self.silence) => return Err(Ended::Silent),
            };
            let body = match moved {
                Moved::Room if self.pongs.is_empty() => return Ok(Said::Room),
                Moved::Room => continue,
                Moved::Heard(body) => body,
            };
            let now = Instant::now();
            self.heard = now;
            let broken = |e: WireError| Ended::Lost(e.into());
            let mut cost = FRAME_COST.saturating_add(body.len() as u64);
            let said = match FromHost::decode(&body).map_err(broken)? {
                FromHost::Ping { seq, clock_ms } => {
                    self.time.heard(clock_ms, now);
                    if self.pongs.len() >= MAX_PONGS {
                        return Err(broken(WireError::Message));
                    }
                    self.pongs.push_back(FromGuest::Pong { seq }.encode());
                    None
                }
                FromHost::Bye(why) => return Err(Ended::Bye(why)),
                FromHost::Rights(rights) => Some(Said::Rights(GuestRights {
                    now: rights.now.consistent(),
                    given: rights.given.consistent(),
                })),
                FromHost::Asked => Some(Said::Asked),
                FromHost::Part { end, bytes } => {
                    match self.parts.add(end, &bytes).map_err(broken)? {
                        None => None,
                        Some(text) => {
                            cost = cost.saturating_add(MESSAGE_COST);
                            let message =
                                decode_server(&text).map_err(|_| broken(WireError::Message))?;
                            Some(Said::Message(Box::new(message), text.len()))
                        }
                    }
                }
                FromHost::Welcome(_) | FromHost::Refused { .. } => {
                    return Err(broken(WireError::Message));
                }
            };
            self.charge(cost, now);
            self.cost(now.elapsed());
            if let Some(said) = said {
                return Ok(said);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A time told to the show computer is never ahead of its clock, however late a ping came,
    /// and is no further behind than the ping that was held up least.
    #[test]
    fn a_time_is_told_by_the_ping_held_up_least_and_never_ahead() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let mut time = HostTime::default();
        assert_eq!(time.date(start), None);
        // The show computer's clock is at 5,000 as this begins. Pings take 3, 900 and 40 ms.
        for (sent, held_up) in [(0, 3), (10_000, 900), (20_000, 40)] {
            time.heard(5000 + sent, start + ms(sent + held_up));
        }
        let pressed = start + ms(20_050);
        assert_eq!(time.date(pressed), Some(25_050 - 3 - 20));
        assert_eq!(time.date(start), Some(5000 - 3 - 20));
        // The best one is forgotten after a while: clocks drift apart.
        time.heard(35_000, start + ms(30_010));
        assert_eq!(time.date(start + ms(30_010)), Some(35_000 - 20));
    }

    #[test]
    fn a_flood_is_read_at_a_bounded_rate() {
        let start = Instant::now();
        let mut allowance = Allowance {
            left: BYTES_AT_ONCE,
            at: start,
        };
        assert_eq!(allowance.take(BYTES_AT_ONCE, start), None);
        let second = Duration::from_secs(1);
        let rest = allowance.take(BYTES_PER_SECOND, start);
        assert_eq!(rest, Some(start + second));
        // A second at the full rate after that is free again.
        let later = start + 2 * second;
        assert_eq!(allowance.take(BYTES_PER_SECOND, later), None);
        assert_eq!(
            allowance.take(BYTES_PER_SECOND, later),
            Some(later + second)
        );
        // What is charged during a rest comes on top of it, also by a clock read earlier.
        let rest = allowance.take(BYTES_PER_SECOND, later);
        assert_eq!(rest, Some(later + 2 * second));
        let rest = allowance.take(BYTES_PER_SECOND / 2, start);
        assert_eq!(rest, Some(later + 5 * second / 2));
        // However long something seems to have taken, reading goes on soon, and at the full rate.
        for _ in 0..3 {
            let rest = allowance.take(u64::MAX, later);
            assert_eq!(rest, Some(later + MAX_REST));
        }
        let paid = later + MAX_REST + second;
        assert_eq!(allowance.take(BYTES_PER_SECOND, paid), None);
    }
}
