// SPDX-License-Identifier: GPL-3.0-or-later

//! The control thread's loop against a running device: wake on an inbox
//! message, when the next deadline enters the lookahead window, or after [`MAX_WAIT`]
//! (5 ms), whichever comes first. Wake jitter never shifts audio: every transition is computed
//! from sample time, and the lookahead commits each start on its exact sample. Each wake ticks
//! every open doc ([`Control::tick`]) and the next wait is the shortest any doc asks for
//! ([`Control::wait_hint`]), so a doc with a deadline near is never held up by an idle one.
//!
//! What has arrived is handled before the tick, so a burst costs one tick, but for no longer
//! than [`MAX_WAIT`]: a flood of messages never holds back the deadlines of any doc. The rest
//! waits for the next wake, which comes at once. What the OSC listeners send
//! ([`Inbox::Osc`]) waits in a line of its own behind everything else, so a GO or a panic from
//! the app never waits behind a console's flood; each line keeps its order.
//!
//! [`MAX_WAIT`]: super::MAX_WAIT

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};

use super::{Control, Flow, Inbox, MAX_WAIT};

/// One wake of the loop, as [`run_observed`] reports it.
#[derive(Clone, Copy, Debug)]
pub struct Wake {
    /// How long the loop asked to sleep ([`Control::wait_hint`]: the minimum over the docs).
    pub wanted: Duration,
    /// Time from asking to wake; meaningful only when `timed_out` (after a message it includes
    /// handling the whole burst).
    pub waited: Duration,
    /// The wait ended by timing out rather than by a message: `waited - wanted` is then the
    /// timer's overshoot, the wake jitter.
    pub timed_out: bool,
}

/// Runs the loop until a shutdown message (or every inbox sender is gone), then stops the show.
pub fn run(control: Control, inbox: &Receiver<Inbox>) {
    run_observed(control, inbox, |_, _| {});
}

/// As [`run`], calling `observe` after every tick with the loop's state and how it woke. For
/// the real-time soak test (wake jitter, counters sampled on the control thread); it runs on the
/// control thread, so it must be quick.
pub fn run_observed(
    control: Control,
    inbox: &Receiver<Inbox>,
    observe: impl FnMut(&mut Control, Wake),
) {
    let start = Instant::now();
    run_clocked(control, inbox, || start.elapsed(), observe);
}

/// As [`run_observed`], how long a wake has handled messages read off `clock` (any monotonic
/// one; a test moves its own by hand).
pub fn run_clocked(
    mut control: Control,
    inbox: &Receiver<Inbox>,
    mut clock: impl FnMut() -> Duration,
    mut observe: impl FnMut(&mut Control, Wake),
) {
    let mut osc = OscLine::default();
    loop {
        // Messages left from the last wake: no sleep.
        let wanted = if osc.0.is_empty() {
            control.wait_hint()
        } else {
            Duration::ZERO
        };
        let began = Instant::now();
        let first = if osc.0.is_empty() {
            match inbox.recv_timeout(wanted) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            None
        };
        let timed_out = first.is_none() && osc.0.is_empty();
        if osc.handle(first, &mut control, inbox, &mut clock) == Flow::Shutdown {
            break;
        }
        let wake = Wake {
            wanted,
            waited: began.elapsed(),
            timed_out,
        };
        control.tick();
        observe(&mut control, wake);
    }
    control.shutdown();
}

/// The OSC listeners' messages ([`Inbox::Osc`]) taken from the inbox and not handled yet. Only
/// theirs are ever held here: a handler that waits for a worker's answer reads the inbox itself.
#[derive(Default)]
struct OscLine(VecDeque<Inbox>);

impl OscLine {
    /// Handles `first` and what arrives meanwhile, the OSC messages last, until nothing is left
    /// or [`MAX_WAIT`] has gone by. At least one OSC message is handled if any waits, whatever
    /// else there is.
    fn handle(
        &mut self,
        first: Option<Inbox>,
        control: &mut Control,
        inbox: &Receiver<Inbox>,
        clock: &mut impl FnMut() -> Duration,
    ) -> Flow {
        let began = clock();
        let mut had_a_turn = false;
        let mut next = first.and_then(|msg| self.or_hold(msg));
        loop {
            let other = next.take().or_else(|| self.next_other(inbox));
            had_a_turn |= other.is_none();
            let Some(msg) = other.or_else(|| self.0.pop_front()) else {
                return Flow::Continue;
            };
            if control.handle(msg) == Flow::Shutdown {
                return Flow::Shutdown;
            }
            if clock().saturating_sub(began) >= MAX_WAIT {
                break;
            }
        }
        match self.0.pop_front() {
            Some(msg) if !had_a_turn => control.handle(msg),
            Some(msg) => {
                self.0.push_front(msg);
                Flow::Continue
            }
            None => Flow::Continue,
        }
    }

    /// The next message in the inbox that is not OSC; the OSC ones before it join the line. Looks
    /// at no more than are there now, so a sender cannot hold the loop here.
    fn next_other(&mut self, inbox: &Receiver<Inbox>) -> Option<Inbox> {
        for _ in 0..inbox.len() {
            let msg = inbox.try_recv().ok()?;
            if let Some(other) = self.or_hold(msg) {
                return Some(other);
            }
        }
        None
    }

    /// `msg` back if it is not OSC; an OSC one joins the line.
    fn or_hold(&mut self, msg: Inbox) -> Option<Inbox> {
        if matches!(msg, Inbox::Osc(_)) {
            self.0.push_back(msg);
            return None;
        }
        Some(msg)
    }
}
