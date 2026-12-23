// SPDX-License-Identifier: GPL-3.0-or-later

//! The thread that builds voices' effect chains (AUD-16). Building one allocates and clears
//! megabytes of delay lines, so the control loop never does it: it asks here and takes the
//! chain from its inbox a moment later. A chain a start waits for goes before those built ahead
//! for cues that may start, also when it was asked for as one of these; an audition's goes between.

use std::collections::VecDeque;
use std::fmt;
use std::panic::catch_unwind;

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use openlab_audio::VoiceEffects;
use openlab_audio::effects::EffectSpec;

use super::DocId;
use super::inbox::Inbox;

/// A chain to build.
pub(super) struct ChainJob {
    /// Named by the answer.
    pub ticket: u64,
    /// The rate of the device it will play on.
    pub rate: u32,
    pub channels: u16,
    pub effects: Vec<EffectSpec>,
    /// A voice that has started waits for it.
    pub urgent: bool,
    /// An audition's, started or not: it goes after what the show waits for.
    pub audition: bool,
}

/// A chain built, or in plain words why it could not be.
pub struct BuiltChain(pub(super) Result<Box<VoiceEffects>, String>);

impl fmt::Debug for BuiltChain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Ok(chain) => write!(f, "BuiltChain(cost {})", chain.cost()),
            Err(why) => write!(f, "BuiltChain({why})"),
        }
    }
}

pub(super) enum Order {
    Build(ChainJob),
    /// A voice has started that waits for the chain of this ticket.
    Hurry(u64),
}

/// The chains still to build.
#[derive(Default)]
struct Queue {
    urgent: VecDeque<(DocId, ChainJob)>,
    auditions: VecDeque<(DocId, ChainJob)>,
    ahead: VecDeque<(DocId, ChainJob)>,
}

impl Queue {
    fn take(&mut self, (doc, order): (DocId, Order)) {
        match order {
            Order::Build(job) if job.audition => self.auditions.push_back((doc, job)),
            Order::Build(job) if job.urgent => self.urgent.push_back((doc, job)),
            Order::Build(job) => self.ahead.push_back((doc, job)),
            // One not there is being built, or was.
            Order::Hurry(ticket) => {
                let at = self.ahead.iter().position(|(_, job)| job.ticket == ticket);
                let job = at.and_then(|at| self.ahead.remove(at));
                self.urgent.extend(job);
            }
        }
    }

    fn next(&mut self) -> Option<(DocId, ChainJob)> {
        (self.urgent.pop_front())
            .or_else(|| self.auditions.pop_front())
            .or_else(|| self.ahead.pop_front())
    }
}

pub(super) struct ChainBuilder {
    orders: Sender<(DocId, Order)>,
    /// Chains asked for and not answered yet.
    pending: usize,
    /// While set, what is asked for stays here: a machine too slow to build a chain in time.
    #[cfg(feature = "test-support")]
    held: Option<Vec<(DocId, Order)>>,
}

impl ChainBuilder {
    /// Starts the thread; each chain comes back as [`Inbox::Chain`]. The thread ends with this.
    pub fn start(inbox: Sender<Inbox>) -> std::io::Result<Self> {
        let (orders, asked) = unbounded();
        std::thread::Builder::new()
            .name("openlab-effects".into())
            .spawn(move || run(&asked, &inbox))?;
        Ok(Self {
            orders,
            pending: 0,
            #[cfg(feature = "test-support")]
            held: None,
        })
    }

    pub fn order(&mut self, doc: DocId, order: Order) {
        #[cfg(feature = "test-support")]
        if let Some(held) = &mut self.held {
            return held.push((doc, order));
        }
        let builds = usize::from(matches!(order, Order::Build(_)));
        // The thread outlives this: it ends only when the sender goes.
        if self.orders.send((doc, order)).is_ok() {
            self.pending += builds;
        }
    }

    /// Test support: chains asked for from now on are not built before `hold` is off again.
    #[cfg(feature = "test-support")]
    pub fn hold(&mut self, hold: bool) {
        let held = if hold { Some(Vec::new()) } else { None };
        for (doc, order) in std::mem::replace(&mut self.held, held)
            .into_iter()
            .flatten()
        {
            self.order(doc, order);
        }
    }

    /// An answer arrived.
    pub fn answered(&mut self) {
        self.pending = self.pending.saturating_sub(1);
    }

    pub fn pending(&self) -> usize {
        self.pending
    }
}

fn run(asked: &Receiver<(DocId, Order)>, inbox: &Sender<Inbox>) {
    let mut queue = Queue::default();
    loop {
        // All that was asked for meanwhile, before the next one is chosen.
        match asked.try_recv() {
            Ok(order) => {
                queue.take(order);
                continue;
            }
            Err(TryRecvError::Disconnected) => return,
            Err(TryRecvError::Empty) => {}
        }
        let Some((doc, job)) = queue.next() else {
            let Ok(order) = asked.recv() else { return };
            queue.take(order);
            continue;
        };
        let ticket = job.ticket;
        let chain = BuiltChain(build(&job));
        if inbox.send(Inbox::Chain { doc, ticket, chain }).is_err() {
            return;
        }
    }
}

fn build(job: &ChainJob) -> Result<Box<VoiceEffects>, String> {
    // A fault costs this one voice its effects, never the thread and with it every later one.
    match catch_unwind(|| VoiceEffects::new(job.rate, job.channels, &job.effects)) {
        Ok(Ok(chain)) => Ok(Box::new(chain)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("a fault in the effects".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GO on a cue whose chain waits behind those of others built ahead has it next, not last, and
    /// before any an audition waits for.
    #[test]
    fn a_chain_built_ahead_goes_first_once_its_cue_has_started() {
        let doc = DocId(1);
        let job = |ticket, urgent, audition| {
            Order::Build(ChainJob {
                ticket,
                rate: 48_000,
                channels: 2,
                effects: Vec::new(),
                urgent,
                audition,
            })
        };
        let build = |ticket, urgent| job(ticket, urgent, false);
        let mut queue = Queue::default();
        for order in [build(1, false), build(2, false), build(3, false)] {
            queue.take((doc, order));
        }
        let mut next = |orders: Vec<Order>| {
            orders.into_iter().for_each(|o| queue.take((doc, o)));
            queue.next().map(|(_, job)| job.ticket)
        };
        let first = vec![job(5, true, true), build(4, true), Order::Hurry(3)];
        assert_eq!(next(first), Some(4));
        assert_eq!(next(vec![Order::Hurry(4)]), Some(3));
        assert_eq!(next(vec![]), Some(5), "the audition's");
        assert_eq!(next(vec![]), Some(1));
        assert_eq!(next(vec![]), Some(2));
        assert_eq!(next(vec![]), None);
    }
}
