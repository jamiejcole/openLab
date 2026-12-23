// SPDX-License-Identifier: GPL-3.0-or-later

//! The thread that builds voices' effect chains (AUD-16). Building one allocates and clears
//! megabytes of delay lines, so the control loop never does it: it asks here and takes the
//! chain from its inbox a moment later. A chain a start waits for goes before those built ahead
//! for cues near a playhead.

use std::fmt;
use std::panic::catch_unwind;

use crossbeam_channel::{Receiver, Sender, select, unbounded};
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

type Order = (DocId, ChainJob);

pub(super) struct ChainBuilder {
    urgent: Sender<Order>,
    ahead: Sender<Order>,
    /// Chains asked for and not answered yet.
    pending: usize,
}

impl ChainBuilder {
    /// Starts the thread; each chain comes back as [`Inbox::Chain`]. The thread ends with this.
    pub fn start(inbox: Sender<Inbox>) -> std::io::Result<Self> {
        let (urgent, urgent_jobs) = unbounded();
        let (ahead, ahead_jobs) = unbounded();
        std::thread::Builder::new()
            .name("openlab-effects".into())
            .spawn(move || run(&urgent_jobs, &ahead_jobs, &inbox))?;
        Ok(Self {
            urgent,
            ahead,
            pending: 0,
        })
    }

    pub fn build(&mut self, doc: DocId, job: ChainJob) {
        let queue = if job.urgent {
            &self.urgent
        } else {
            &self.ahead
        };
        // The thread outlives this: it ends only when these senders go.
        if queue.send((doc, job)).is_ok() {
            self.pending += 1;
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

fn run(urgent: &Receiver<Order>, ahead: &Receiver<Order>, inbox: &Sender<Inbox>) {
    loop {
        let order = urgent.try_recv().or_else(|_| {
            select! {
                recv(urgent) -> order => order,
                recv(ahead) -> order => order,
            }
        });
        let Ok((doc, job)) = order else { return };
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
