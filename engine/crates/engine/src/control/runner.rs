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
//! the app never waits behind a console's flood; each line keeps its order. A message that
//! stops or pauses voids the starts it is for that wait in the OSC line: they were sent
//! before it, and must not start again what it stopped (`halts`).
//!
//! [`MAX_WAIT`]: super::MAX_WAIT

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError};

use openlab_core::protocol::{ClientMessage, ErrorCode, LogLevel};

use super::halts::{Halt, STOPPED_FIRST};
use super::transport::Stopped;
use super::{Control, Flow, Inbox, MAX_WAIT, fail};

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
    let mut early = None;
    loop {
        // Messages left from the last wake: no sleep.
        let wanted = if early.is_some() {
            Duration::ZERO
        } else if osc.waiting.is_empty() {
            control.wait_hint()
        } else {
            Duration::ZERO
        };
        let began = Instant::now();
        let first = if early.is_some() {
            early.take()
        } else if osc.waiting.is_empty() {
            match inbox.recv_timeout(wanted) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            None
        };
        let timed_out = first.is_none() && osc.waiting.is_empty();
        if osc.handle(first, &mut control, inbox, &mut clock) == Flow::Shutdown {
            break;
        }
        let wake = Wake {
            wanted,
            waited: began.elapsed(),
            timed_out,
        };
        control.tick();
        early = osc.after_tick(&mut control, inbox);
        observe(&mut control, wake);
    }
    control.shutdown();
}

/// The OSC listeners' messages ([`Inbox::Osc`]) taken from the inbox and not handled yet. Only
/// theirs are ever held here: a handler that waits for a worker's answer reads the inbox itself.
/// Each with its number in the order they came.
#[derive(Default)]
struct OscLine {
    waiting: VecDeque<(u64, Inbox)>,
    next: u64,
}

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
            if let Some((stopped, halt)) = other.as_ref().and_then(|msg| control.stops(msg)) {
                self.halt(stopped, &halt, control);
            }
            let flow = match other {
                Some(msg) => control.handle(msg),
                None => match self.waiting.pop_front() {
                    Some((number, msg)) => control.handle_waited(number, msg),
                    None => return Flow::Continue,
                },
            };
            if flow == Flow::Shutdown {
                return Flow::Shutdown;
            }
            if clock().saturating_sub(began) >= MAX_WAIT {
                break;
            }
        }
        if !had_a_turn && let Some((number, msg)) = self.waiting.pop_front() {
            return control.handle_waited(number, msg);
        }
        Flow::Continue
    }

    /// Guests' stops are carried out in a tick: they void what the OSC listeners sent before as any
    /// other stop does. Gives back a message that is not theirs, if one was met on the way to those
    /// still in the inbox, to be handled first.
    fn after_tick(&mut self, control: &mut Control, inbox: &Receiver<Inbox>) -> Option<Inbox> {
        let stopped = std::mem::take(&mut control.eng.guests.stopped);
        if stopped.is_empty() {
            return None;
        }
        let other = self.next_other(inbox);
        for (doc, halt) in stopped {
            self.halt(Stopped::Doc(doc), &halt, control);
        }
        other
    }

    /// What waits is judged against `halt` in the docs `stopped` as its turn comes. What is void
    /// whatever cue it is for goes out of the line now, each with the trigger record sent ahead of
    /// it, and is answered as refused. The rest keeps its order.
    fn halt(&mut self, stopped: Stopped, halt: &Halt, control: &mut Control) {
        if self.waiting.is_empty() {
            return;
        }
        control.halt_osc(stopped, halt, self.next);
        if matches!(halt, Halt::Cues(_)) {
            return;
        }
        let mut kept = VecDeque::with_capacity(self.waiting.len());
        let mut voided = 0u64;
        for (number, msg) in std::mem::take(&mut self.waiting) {
            if let Inbox::Osc(osc) = &msg
                && let Inbox::Conn {
                    doc: Some(doc),
                    message: ClientMessage::Transport { id, action },
                    reply,
                } = &**osc
                && stopped.covers(*doc)
                && halt.voids(action)
            {
                fail(reply, *id, ErrorCode::CommandRefused, STOPPED_FIRST);
                kept.pop_back_if(
                    |(_, last)| matches!(last, Inbox::Osc(m) if matches!(**m, Inbox::Trigger { .. })),
                );
                voided += 1;
            } else {
                kept.push_back((number, msg));
            }
        }
        self.waiting = kept;
        if voided > 0 {
            let text = format!(
                "{voided} OSC message(s) waiting for their turn not carried out: everything was \
                 stopped or paused"
            );
            control.eng.log(LogLevel::Warn, text);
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
            self.waiting.push_back((self.next, msg));
            self.next += 1;
            return None;
        }
        Some(msg)
    }
}
