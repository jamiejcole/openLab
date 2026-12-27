// SPDX-License-Identifier: GPL-3.0-or-later

//! Tests the codes others give against the one shown. Each test costs a stretch of the code
//! ([`stretch`]), a few tenths of a second of a processor on an old Mac, so they are done one at a
//! time on a thread that does nothing else and ends when none is left. Few may wait; whoever finds
//! no room is told to try again.

use std::collections::VecDeque;
use std::net::IpAddr;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use openlab_core::CollabCode;
use tokio::sync::oneshot;

use super::keys::{CodeKey, Proof, Session, Side, stretch};
use crate::lock;

/// Guesses that wait in each of the two queues. All of them and the one under way are done well
/// within the time a computer has to say who it is.
const MAX_WAITING: usize = 8;

pub(super) struct Guess {
    pub from: IpAddr,
    /// From a computer in the list: it goes ahead of all strangers, in a queue of its own.
    pub known: bool,
    /// The code to test against.
    pub code: Arc<CollabCode>,
    pub session: Session,
    pub proof: Proof,
}

/// The stretched code if the proof was right. Closed without one: sharing was switched off.
pub(super) type Answer = oneshot::Receiver<Option<CodeKey>>;

struct Waiting {
    guess: Guess,
    answer: oneshot::Sender<Option<CodeKey>>,
}

#[derive(Default)]
struct Queues {
    /// False while sharing is off.
    open: bool,
    known: VecDeque<Waiting>,
    strangers: VecDeque<Waiting>,
    /// Whether the thread runs.
    running: bool,
    /// Holds the thread at each stretch until it was let through twice: once as it gets there,
    /// once to go on.
    #[cfg(test)]
    gate: Option<crossbeam_channel::Receiver<()>>,
    #[cfg(test)]
    stretches: usize,
}

#[derive(Default)]
pub(super) struct Guesses(Mutex<Queues>);

impl Guesses {
    pub fn open(&self) {
        lock(&self.0).open = true;
    }

    /// Forgets all that wait and takes no more. A stretch under way ends by itself, unheard.
    pub fn close(&self) {
        let mut queues = lock(&self.0);
        queues.open = false;
        queues.known.clear();
        queues.strangers.clear();
    }

    /// Has a guess tested; `None`: there is no room for it. An address has one waiting at most, so
    /// one computer does not fill the queue. Returns at once.
    pub fn ask(self: &Arc<Self>, guess: Guess) -> Option<Answer> {
        let mut queues = lock(&self.0);
        if !queues.open {
            return None;
        }
        let known = guess.known;
        let queue = queues.of(known);
        // Those that gave up, or were sent away from the door.
        queue.retain(|w| !w.answer.is_closed());
        if queue.len() >= MAX_WAITING || queue.iter().any(|w| w.guess.from == guess.from) {
            return None;
        }
        let (answer, heard) = oneshot::channel();
        queue.push_back(Waiting { guess, answer });
        if !queues.running {
            let own = self.clone();
            let started = std::thread::Builder::new()
                .name("openlab-codes".into())
                .spawn(move || own.run());
            if started.is_err() {
                queues.of(known).pop_back();
                return None;
            }
            queues.running = true;
        }
        Some(heard)
    }

    fn run(&self) {
        // A flood of strangers may keep this at work all through a show.
        crate::platform::priority::give_way();
        while let Some(Waiting { guess, answer }) = self.next() {
            if answer.is_closed() {
                continue;
            }
            #[cfg(test)]
            self.pass_gate();
            // A fault costs this guess alone.
            let right = catch_unwind(AssertUnwindSafe(|| {
                let key = stretch(&guess.code, &guess.session);
                key.check(Side::Joining, &guess.session, &guess.proof)
                    .then_some(key)
            }));
            let _ = answer.send(right.unwrap_or(None));
        }
    }

    /// The next to test. `None` ends the thread, and is said under the same lock.
    fn next(&self) -> Option<Waiting> {
        let mut queues = lock(&self.0);
        let next = queues
            .known
            .pop_front()
            .or_else(|| queues.strangers.pop_front());
        queues.running = next.is_some();
        next
    }
}

impl Queues {
    fn of(&mut self, known: bool) -> &mut VecDeque<Waiting> {
        if known {
            &mut self.known
        } else {
            &mut self.strangers
        }
    }
}

#[cfg(test)]
impl Guesses {
    /// Until the sender is dropped, each stretch waits for two sends: the first returns once the
    /// thread is about to stretch, the second lets it.
    pub fn hold(&self) -> crossbeam_channel::Sender<()> {
        let (tx, rx) = crossbeam_channel::bounded(0);
        lock(&self.0).gate = Some(rx);
        tx
    }

    fn pass_gate(&self) {
        let gate = {
            let mut queues = lock(&self.0);
            queues.stretches += 1;
            queues.gate.clone()
        };
        if let Some(gate) = gate {
            let _ = gate.recv();
            let _ = gate.recv();
        }
    }

    pub fn stretches(&self) -> usize {
        lock(&self.0).stretches
    }
}

#[cfg(test)]
mod tests {
    use super::super::keys::{Identity, new_code};
    use super::super::testing::guard;
    use super::*;

    /// A thousand strangers from as many addresses get a queue's worth of stretches and no more,
    /// and a computer that is known goes ahead of those that wait. Switched off, nobody is
    /// waited for but the one under way.
    #[tokio::test]
    async fn a_flood_is_held_to_a_short_queue_and_a_known_computer_goes_ahead() {
        let guesses = Arc::new(Guesses::default());
        let code = Arc::new(new_code().unwrap());
        let public = || Identity::generate().unwrap().public();
        let session = Session {
            salt: [1; 32],
            exporter: [2; 32],
            joining: public(),
            host: public(),
        };
        let right = stretch(&code, &session).prove(Side::Joining, &session);
        let ask = |n: u32, known, proof| {
            guesses.ask(Guess {
                from: IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_0000 + n)),
                known,
                code: code.clone(),
                session,
                proof,
            })
        };
        assert!(ask(0, false, right).is_none(), "sharing is off");
        guesses.open();
        let gate = guesses.hold();
        let wrong = Proof([0; 32]);
        let first = ask(0, false, wrong).unwrap();
        gate.send(()).unwrap();
        let taken: Vec<_> = (1..1000).filter_map(|n| ask(n, false, wrong)).collect();
        assert_eq!(taken.len(), MAX_WAITING);
        let known = ask(1, true, right).expect("a place of its own");
        assert!(ask(1, true, right).is_none(), "one of an address");

        // The first and the known one, and no stranger between.
        for step in [(), (), ()] {
            gate.send(step).unwrap();
        }
        assert!(guard("the first", first).await.unwrap().is_none());
        assert!(guard("the known one", known).await.unwrap().is_some());

        // A stranger's stretch is under way as sharing is switched off.
        gate.send(()).unwrap();
        guesses.close();
        drop(gate);
        let mut heard = 0;
        for answer in taken {
            heard += usize::from(guard("an answer", answer).await.is_ok());
        }
        assert_eq!((heard, guesses.stretches()), (1, 3));
    }
}
