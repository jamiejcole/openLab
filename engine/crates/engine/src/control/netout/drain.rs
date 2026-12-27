// SPDX-License-Identifier: GPL-3.0-or-later

//! TCP connections whose text or hex message is written and whose own end is closed, waiting for
//! the device to close its end. What it sends meanwhile is read and thrown away: closing with
//! something unread sends a reset, which can take the message with it before the device has read
//! it (one that greets first). Nothing waits for them: the destination's worker looks at them
//! between messages, never blocking, and they are bounded in time, bytes and number.
//!
//! What cannot be known: past a bound the connection closes, and a device that sends only then
//! may still lose the message.

use super::*;

use std::collections::VecDeque;
use std::io::{ErrorKind, Read};
use std::net::Shutdown;

/// A device has this long to close its end.
pub const DRAIN_TIME: Duration = Duration::from_secs(2);
/// A worker with connections waiting looks at them this often.
pub(super) const DRAIN_POLL: Duration = Duration::from_millis(20);
/// Most bytes read from one connection.
pub const DRAIN_BYTES: usize = 256 * 1024;
/// Most connections waiting for one destination; one more closes its oldest.
pub const MAX_DRAINS_EACH: usize = 16;
/// Most waiting in the whole engine; one more closes the oldest.
pub const MAX_DRAINS: usize = 64;

struct Drain {
    to: Destination,
    stream: TcpStream,
    /// On the transport's clock ([`Transport::now_ms`]), as every `now_ms` here.
    since_ms: u64,
    left: usize,
}

impl Drain {
    /// Reads what has come, without waiting; whether the connection is to stay open.
    fn read(&mut self) -> bool {
        let mut buf = [0; 4096];
        while self.left > 0 {
            match self.stream.read(&mut buf) {
                Ok(0) => return false,
                Ok(n) => self.left = self.left.saturating_sub(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return e.kind() == ErrorKind::WouldBlock,
            }
        }
        false
    }
}

/// Every destination's waiting connections, the oldest first.
pub(super) struct Drains {
    waiting: VecDeque<Drain>,
    pub(super) time: Duration,
}

impl Default for Drains {
    fn default() -> Self {
        Self {
            waiting: VecDeque::new(),
            time: DRAIN_TIME,
        }
    }
}

impl Drains {
    /// Closes our end of `stream`, all written, and keeps it until the device closes its own.
    pub(super) fn add(&mut self, to: &Destination, stream: TcpStream, now_ms: u64) {
        // An error here: the device has closed already, or the connection cannot be looked at
        // without waiting.
        if stream.shutdown(Shutdown::Write).is_err() || stream.set_nonblocking(true).is_err() {
            return;
        }
        // Those that are done make room first.
        self.look(None, now_ms);
        self.waiting.push_back(Drain {
            to: to.clone(),
            stream,
            since_ms: now_ms,
            left: DRAIN_BYTES,
        });
        if self.count(to) > MAX_DRAINS_EACH
            && let Some(oldest) = self.waiting.iter().position(|d| d.to == *to)
        {
            self.waiting.remove(oldest);
        }
        if self.waiting.len() > MAX_DRAINS {
            self.waiting.pop_front();
        }
    }

    /// Looks at the connections to `to` and closes those that are done; whether any is left.
    pub(super) fn tend(&mut self, to: &Destination, now_ms: u64) -> bool {
        self.look(Some(to), now_ms);
        self.count(to) > 0
    }

    pub(super) fn count(&self, to: &Destination) -> usize {
        self.waiting.iter().filter(|d| d.to == *to).count()
    }

    fn look(&mut self, only: Option<&Destination>, now_ms: u64) {
        let time = u64::try_from(self.time.as_millis()).unwrap_or(u64::MAX);
        self.waiting.retain_mut(|d| {
            only.is_some_and(|to| d.to != *to)
                || (d.read() && now_ms.saturating_sub(d.since_ms) < time)
        });
    }
}
