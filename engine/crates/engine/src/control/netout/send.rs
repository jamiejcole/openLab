// SPDX-License-Identifier: GPL-3.0-or-later

use super::drain::{DRAIN_POLL, DRAIN_TIME};
use super::*;

use crossbeam_channel::RecvTimeoutError;

impl NetOut {
    /// Hands an OSC packet to its destination's worker.
    pub fn send(&mut self, patch: &NetworkPatch, cue: CueId, packet: Vec<u8>) -> SendOutcome {
        self.queue(patch, cue, packet, false)
    }

    /// Hands the bytes of a text or hex message to its destination's worker.
    pub fn send_raw(&mut self, patch: &NetworkPatch, cue: CueId, bytes: Vec<u8>) -> SendOutcome {
        self.queue(patch, cue, bytes, true)
    }

    fn queue(
        &mut self,
        patch: &NetworkPatch,
        cue: CueId,
        packet: Vec<u8>,
        raw: bool,
    ) -> SendOutcome {
        if self.disabled() {
            return SendOutcome::Suppressed;
        }
        let to = Destination::of(patch);
        if self.links.get(&patch.id).is_none_or(|l| l.to != to) {
            self.drop_link(patch.id);
            self.retiring.retain(|p| p.load(Ordering::SeqCst) > 0);
            if self.links.len() + self.retiring.len() >= MAX_LINKS {
                // Free a sender with nothing queued and nothing being sent (a worker stuck in a
                // resolver or a connect is not idle).
                let idle = self
                    .links
                    .iter()
                    .find(|(_, l)| l.pending.load(Ordering::SeqCst) == 0)
                    .map(|(id, _)| *id);
                match idle {
                    Some(id) => self.drop_link(id),
                    None if self.links.len() < MAX_LINKS => {
                        return SendOutcome::Refused(
                            "too many senders are stuck on slow destinations".to_owned(),
                        );
                    }
                    None => {
                        return SendOutcome::Refused("too many network destinations".to_owned());
                    }
                }
            }
            match self.spawn_link(patch.id, to) {
                Ok(link) => {
                    self.links.insert(patch.id, link);
                }
                Err(e) => return SendOutcome::Refused(format!("could not start a sender: {e}")),
            }
        }
        let queued_ms = self.transport.now_ms();
        let Some(link) = self.links.get(&patch.id) else {
            return SendOutcome::Refused("no sender".to_owned());
        };
        self.outstanding.fetch_add(1, Ordering::SeqCst);
        link.pending.fetch_add(1, Ordering::SeqCst);
        match link.tx.try_send(Job {
            cue,
            packet,
            raw,
            queued_ms,
        }) {
            Ok(()) => SendOutcome::Queued,
            Err(TrySendError::Full(_)) => {
                link.pending.fetch_sub(1, Ordering::SeqCst);
                self.outstanding.fetch_sub(1, Ordering::SeqCst);
                SendOutcome::Refused("too many messages waiting for the destination".to_owned())
            }
            Err(TrySendError::Disconnected(_)) => {
                link.pending.fetch_sub(1, Ordering::SeqCst);
                self.outstanding.fetch_sub(1, Ordering::SeqCst);
                // The worker is gone; the next message starts a new one.
                self.drop_link(patch.id);
                SendOutcome::Refused("the sender stopped".to_owned())
            }
        }
    }

    /// Removes a sender. One with work still pending keeps counting against [`MAX_LINKS`].
    pub(super) fn drop_link(&mut self, id: NetworkPatchId) {
        if let Some(link) = self.links.remove(&id)
            && link.pending.load(Ordering::SeqCst) > 0
        {
            self.retiring.push(link.pending);
        }
    }

    fn spawn_link(&mut self, patch: NetworkPatchId, to: Destination) -> std::io::Result<Link> {
        let known = self
            .lookups
            .get(&patch)
            .filter(|l| l.host == to.host && l.port == to.port)
            .map(|l| l.known.clone())
            .unwrap_or_default();
        let cache: Resolved = Arc::new(Mutex::new(known));
        let (tx, rx) = bounded::<Job>(LINK_QUEUE);
        let transport = Arc::clone(&self.transport);
        let inbox = self.inbox.clone();
        let dest = to.clone();
        let outstanding = Arc::clone(&self.outstanding);
        let gate = Gate {
            switches: Arc::clone(&self.switches),
            own: Arc::clone(&self.own),
            copy: OwnCopy::default(),
        };
        let resolved = Arc::clone(&cache);
        let pending = Arc::new(AtomicUsize::new(0));
        let busy = Arc::clone(&pending);
        let doc = self.doc;
        thread::Builder::new()
            .name("openlab-net-send".into())
            .spawn(move || {
                let mut gate = gate;
                // Ends when the control thread drops the link (a destination that changed, or
                // shutdown), after sending what is queued.
                let failed = |cue, raw, reason, from_transport| {
                    let _ = inbox.send(Inbox::Net(
                        doc,
                        NetAnswer::SendFailed {
                            cue,
                            patch,
                            destination: dest.clone(),
                            reason,
                            from_transport,
                            raw,
                        },
                    ));
                };
                let mut draining = false;
                loop {
                    let next = if draining {
                        rx.recv_timeout(DRAIN_POLL)
                    } else {
                        rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
                    };
                    let job = match next {
                        Ok(job) => job,
                        Err(RecvTimeoutError::Timeout) => {
                            draining = transport.drain(&dest);
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    // Counts the job off even if the transport panics and the worker unwinds.
                    let done = JobDone {
                        pending: &busy,
                        outstanding: &outstanding,
                    };
                    let outcome = if gate.switches.off().is_all() {
                        Ok(())
                    } else if transport.now_ms().saturating_sub(job.queued_ms) > MAX_MESSAGE_AGE_MS
                    {
                        Err(("destination too late".to_owned(), false))
                    } else {
                        let found = crate::lock(&resolved).clone();
                        let sent = match gate.pass(&*transport, &dest, found) {
                            Ok(Passed::To(found)) if job.raw => {
                                transport.send_raw(&dest, &found, &job.packet)
                            }
                            Ok(Passed::To(found)) => transport.send(&dest, &found, &job.packet),
                            Ok(Passed::HeldBack { local }) => {
                                let _ = inbox.send(Inbox::Net(
                                    doc,
                                    NetAnswer::HeldBack {
                                        cue: job.cue,
                                        destination: dest.clone(),
                                        local,
                                        raw: job.raw,
                                    },
                                ));
                                Ok(())
                            }
                            Err(e) => Err(e),
                        };
                        sent.map_err(|e| (e, true))
                    };
                    if let Err((reason, from_transport)) = outcome {
                        failed(job.cue, job.raw, reason, from_transport);
                    }
                    // Counted off by now, so nothing waits for this.
                    drop(done);
                    draining = transport.drain(&dest);
                }
                // The show closed or the destination changed: nobody waits for this thread, and
                // the last messages' connections still close in order.
                let end = Instant::now() + DRAIN_TIME;
                while draining {
                    thread::sleep(DRAIN_POLL);
                    // Asked before the last look, which then finds every one past its time.
                    let over = Instant::now() >= end;
                    draining = transport.drain(&dest) && !over;
                }
            })?;
        Ok(Link {
            to,
            tx,
            cache,
            pending,
        })
    }
}

/// What a worker asks, before it sends, whether output to the address is on.
struct Gate {
    switches: Arc<OutputSwitches>,
    own: Arc<OwnAddresses>,
    copy: OwnCopy,
}

enum Passed {
    /// To be sent to these (none: the transport finds them).
    To(Vec<SocketAddr>),
    HeldBack {
        local: bool,
    },
}

impl Gate {
    /// Where a message to `to` may go, of the addresses `found` for it. With all output on: there,
    /// as they are. Else a name not looked up yet is looked up here, on the worker, and the switches
    /// are read after that. An address that is off ends the list, so that no message goes to a
    /// later one it would not have reached.
    fn pass(
        &mut self,
        transport: &dyn Transport,
        to: &Destination,
        found: Vec<SocketAddr>,
    ) -> Result<Passed, String> {
        if self.switches.off() == NetworkOutputOverrides::default() {
            return Ok(Passed::To(found));
        }
        let found = match literal(&to.host) {
            Some(ip) => vec![SocketAddr::new(ip, to.port)],
            None if found.is_empty() => transport.resolve(&to.host, to.port)?,
            None => found,
        };
        let mut found = prefer_ipv4(&found);
        let Some(first) = found.first().copied() else {
            return Err("the host has no address".to_owned());
        };
        self.copy.follow(&self.own);
        let off = self.switches.off();
        let on = (found.iter())
            .take_while(|a| !is_held_back(off, &self.copy, a.ip()))
            .count();
        if on == 0 {
            return Ok(Passed::HeldBack {
                local: self.copy.holds(first.ip()),
            });
        }
        found.truncate(on);
        Ok(Passed::To(found))
    }
}

/// Counts one job off a link's `pending` and the engine's `outstanding` when dropped.
struct JobDone<'a> {
    pending: &'a AtomicUsize,
    outstanding: &'a AtomicUsize,
}

impl Drop for JobDone<'_> {
    fn drop(&mut self) {
        self.pending.fetch_sub(1, Ordering::SeqCst);
        self.outstanding.fetch_sub(1, Ordering::SeqCst);
    }
}
