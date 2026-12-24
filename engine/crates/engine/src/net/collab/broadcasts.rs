// SPDX-License-Identifier: GPL-3.0-or-later

//! The control thread's broadcasts for the guests of shows shared here. The fan-out task offers
//! each to every guest's own bounded queue and never waits: a guest whose queue is full is cut
//! off, and takes the show anew when it joins again.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use openlab_core::protocol::DocId;
use tokio::sync::{mpsc, oneshot};

use crate::control::Outgoing;
use crate::lock;
use crate::net::hub::Kind;

/// Broadcasts that can wait for one guest: tens of seconds of a busy show, which is longer than a
/// snapshot it asked for takes.
const GUEST_QUEUE: usize = 4096;
/// Meters, progress and the like are dropped for a guest this many are waiting for.
const LOSSY_QUEUE: usize = 64;
/// What waits for one guest, in bytes as the apps here are sent it. The messages are shared by
/// all guests.
const GUEST_BYTES: usize = 64 * 1024 * 1024;

struct Slot {
    id: u64,
    doc: DocId,
    tx: mpsc::Sender<(Arc<Outgoing>, usize)>,
    /// Bytes waiting.
    bytes: Arc<AtomicUsize>,
    /// Dropped with the slot: the guest is cut off.
    _held: oneshot::Sender<()>,
}

#[derive(Default)]
struct Slots {
    slots: Vec<Slot>,
    next: u64,
}

/// Where guests' links subscribe.
#[derive(Clone, Default)]
pub struct Broadcasts(Arc<Mutex<Slots>>);

impl std::fmt::Debug for Broadcasts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Broadcasts")
    }
}

/// What one guest is still to be sent. Dropping it ends the subscription.
pub struct Subscription {
    id: u64,
    slots: Weak<Mutex<Slots>>,
    rx: mpsc::Receiver<(Arc<Outgoing>, usize)>,
    bytes: Arc<AtomicUsize>,
    cut: oneshot::Receiver<()>,
}

impl Broadcasts {
    /// Everything about `doc` from now on.
    pub fn subscribe(&self, doc: DocId) -> Subscription {
        let (tx, rx) = mpsc::channel(GUEST_QUEUE);
        let (held, cut) = oneshot::channel();
        let bytes = Arc::new(AtomicUsize::new(0));
        let mut slots = lock(&self.0);
        let id = slots.next;
        slots.next += 1;
        slots.slots.push(Slot {
            id,
            doc,
            tx,
            bytes: Arc::clone(&bytes),
            _held: held,
        });
        Subscription {
            id,
            slots: Arc::downgrade(&self.0),
            rx,
            bytes,
            cut,
        }
    }

    /// Offers one broadcast to the guests of its doc. `size`: its length on the wire; `None`: it
    /// is too long for it.
    pub fn offer(&self, out: Outgoing, size: Option<usize>) {
        let mut slots = lock(&self.0);
        let wants = |s: &Slot| out.doc.is_none_or(|doc| doc == s.doc);
        if !slots.slots.iter().any(wants) {
            return;
        }
        let lossy = Kind::of(&out.message) == Kind::Lossy;
        let out = Arc::new(out);
        slots.slots.retain(|s| {
            if out.doc.is_some_and(|doc| doc != s.doc) {
                return true;
            }
            let waiting = s.tx.max_capacity().saturating_sub(s.tx.capacity());
            if lossy && (waiting >= LOSSY_QUEUE || size.is_none()) {
                return true;
            }
            let Some(size) = size else {
                return false;
            };
            let before = s.bytes.fetch_add(size, Ordering::AcqRel);
            before.saturating_add(size) <= GUEST_BYTES
                && s.tx.try_send((Arc::clone(&out), size)).is_ok()
        });
    }
}

impl Subscription {
    /// The next broadcast, if `take` says so; `None`: the guest did not keep up and is cut off, or
    /// the engine is stopping.
    pub(super) async fn next(&mut self, take: bool) -> Option<Arc<Outgoing>> {
        tokio::select! {
            biased;
            _ = &mut self.cut => None,
            next = self.rx.recv(), if take => {
                let (out, size) = next?;
                self.bytes.fetch_sub(size, Ordering::AcqRel);
                Some(out)
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(slots) = self.slots.upgrade() {
            lock(&slots).slots.retain(|s| s.id != self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use openlab_core::protocol::{LogLevel, ServerMessage};

    use super::*;

    fn runtime(seq: u64) -> Outgoing {
        Outgoing::doc(
            DocId(1),
            ServerMessage::Runtime {
                seq,
                changes: vec![],
            },
        )
    }

    fn meters() -> Outgoing {
        Outgoing::doc(
            DocId(1),
            ServerMessage::Meters {
                outputs: vec![],
                cues: vec![],
            },
        )
    }

    fn waiting(s: &mut Subscription) -> usize {
        std::iter::from_fn(|| s.next(true).now_or_never().flatten()).count()
    }

    fn is_cut(s: &mut Subscription) -> bool {
        matches!(s.next(false).now_or_never(), Some(None))
    }

    /// A guest that does not keep up is cut off, by number or by size; the others are not, and get
    /// everything. Meters never cut one off and never fill its queue.
    #[test]
    fn a_guest_that_does_not_keep_up_is_cut_off_alone() {
        let all = Broadcasts::default();
        let mut slow = all.subscribe(DocId(1));
        let mut fast = all.subscribe(DocId(1));
        let mut other = all.subscribe(DocId(2));
        for _ in 0..2 * GUEST_QUEUE {
            all.offer(meters(), Some(100));
        }
        assert_eq!(waiting(&mut fast), LOSSY_QUEUE);
        for seq in 0..GUEST_QUEUE - LOSSY_QUEUE {
            all.offer(runtime(seq as u64), Some(100));
            assert_eq!(waiting(&mut fast), 1);
        }
        assert!(!is_cut(&mut slow));
        all.offer(runtime(9999), Some(100));
        assert!(is_cut(&mut slow) && !is_cut(&mut fast) && !is_cut(&mut other));
        assert_eq!((waiting(&mut fast), waiting(&mut other)), (1, 0));

        let mut slow = all.subscribe(DocId(1));
        for seq in 0..2 {
            all.offer(runtime(seq), Some(GUEST_BYTES / 2));
            assert_eq!(waiting(&mut fast), 1);
        }
        assert!(!is_cut(&mut slow));
        all.offer(runtime(2), Some(1));
        assert!(is_cut(&mut slow) && !is_cut(&mut fast));

        // One that cannot be sent at all: the copies cannot be right any more.
        all.offer(meters(), None);
        assert!(!is_cut(&mut fast));
        all.offer(runtime(3), None);
        assert!(is_cut(&mut fast) && !is_cut(&mut other));
        let log = ServerMessage::Log {
            level: LogLevel::Info,
            message: String::new(),
        };
        all.offer(Outgoing::all(log), Some(1));
        assert_eq!(waiting(&mut other), 1, "about the whole engine");
        drop(other);
        assert!(lock(&all.0).slots.is_empty());
    }
}
