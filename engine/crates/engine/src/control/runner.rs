// SPDX-License-Identifier: GPL-3.0-or-later

//! The control thread's loop against a running device: wake on an inbox
//! message, when the next deadline enters the lookahead window, or after [`MAX_WAIT`]
//! (5 ms), whichever comes first. Wake jitter never shifts audio: every transition is computed
//! from sample time, and the lookahead commits each start on its exact sample. Each wake ticks
//! every open doc ([`Control::tick`]) and the next wait is the shortest any doc asks for
//! ([`Control::wait_hint`]), so a doc with a deadline near is never held up by an idle one.
//!
//! Every message is carried out in the order it came, whoever sent it; none goes ahead of another
//! and none is left out for one that came after it. What has arrived is handled before the tick, so
//! a burst costs one tick, but for no longer than [`MAX_WAIT`]: a flood of messages never holds back
//! the deadlines of any doc. The rest waits for the next wake, which comes at once.
//!
//! A stop of the whole show is besides heard as it arrives, so that no backlog keeps the show
//! sounding: what sounds and shows then is hushed ([`Control::hush`]), once for each show however many
//! stops wait, which changes nothing of what the messages before it find. One that a message before it
//! may yet have refused is heard in its turn alone.
//!
//! [`MAX_WAIT`]: super::MAX_WAIT

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};

use super::hush::Hushed;
use super::{Control, Flow, Inbox, MAX_WAIT};

impl Control {
    fn reads_the_inbox(&self) -> bool {
        #[cfg(feature = "test-support")]
        return self.eng.config.virtual_device.is_some();
        #[cfg(not(feature = "test-support"))]
        false
    }

    /// Whether a stop of the whole show is heard before its turn.
    fn hushes(&self) -> bool {
        #[cfg(feature = "test-support")]
        return self.eng.config.hushes && !self.reads_the_inbox();
        #[cfg(not(feature = "test-support"))]
        true
    }
}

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
    let mut line = Line::default();
    loop {
        // Not at all if messages are left from the last wake.
        let wanted = if line.is_empty() {
            control.wait_hint()
        } else {
            Duration::ZERO
        };
        let began = Instant::now();
        if line.is_empty() {
            match inbox.recv_timeout(wanted) {
                Ok(msg) => line.push(&mut control, msg),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let timed_out = line.is_empty();
        if handle_arrived(&mut line, &mut control, inbox, &mut clock) == Flow::Shutdown {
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

/// The messages that have arrived, each with its stops that were hushed as it did.
#[derive(Default)]
struct Line {
    waiting: VecDeque<(Inbox, Hushed)>,
    /// How many of them may change whether a stop is allowed.
    unsettling: usize,
}

impl Line {
    fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    fn next(&mut self) -> Option<(Inbox, Hushed)> {
        let next = self.waiting.pop_front()?;
        self.unsettling -= usize::from(!next.0.leaves_stops_as_they_are());
        Some(next)
    }

    fn push(&mut self, control: &mut Control, msg: Inbox) {
        let hushed = if control.hushes() {
            control.hush(&msg, self.unsettling == 0)
        } else {
            Hushed::new()
        };
        self.unsettling += usize::from(!msg.leaves_stops_as_they_are());
        self.waiting.push_back((msg, hushed));
    }
}

/// Handles what is in line and what arrives meanwhile, in order, until nothing is left or
/// [`MAX_WAIT`] has gone by.
fn handle_arrived(
    line: &mut Line,
    control: &mut Control,
    inbox: &Receiver<Inbox>,
    clock: &mut impl FnMut() -> Duration,
) -> Flow {
    let began = clock();
    take_in(line, control, inbox);
    while let Some((msg, hushed)) = line.next() {
        if control.handle_hushed(msg, hushed) == Flow::Shutdown {
            return Flow::Shutdown;
        }
        take_in(line, control, inbox);
        if clock().saturating_sub(began) >= MAX_WAIT {
            break;
        }
    }
    Flow::Continue
}

/// Puts what is in the inbox now in line, and hushes at once what the stops of the whole show in it
/// will stop.
fn take_in(line: &mut Line, control: &mut Control, inbox: &Receiver<Inbox>) {
    // A stepped virtual device reads the inbox itself while it waits for a worker's answer: what
    // it finds there must not have older messages in line behind it.
    let most = if control.reads_the_inbox() {
        usize::from(line.is_empty())
    } else {
        inbox.len()
    };
    for msg in inbox.try_iter().take(most) {
        line.push(control, msg);
    }
}
