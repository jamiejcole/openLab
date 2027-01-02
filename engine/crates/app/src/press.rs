// SPDX-License-Identifier: GPL-3.0-or-later

//! The order of what the operator fires. A press is sent as it is made, on its workspace's connection,
//! so a stop of one workspace is read after the GO before it. Esc is the exception: the engine stops
//! reading a connection with many messages unanswered, so on a workspace's it would wait behind the
//! edits of a drag. It goes on the app's own connection, and never waits.
//!
//! So the engine can carry out an Esc before a start pressed ahead of it, which would then play on. Its
//! answers name the place of each in the workspace's order of events (`seq`), and [`Order`] compares
//! those, never the order in which answers come: such a start gets the Esc again, behind it. A press
//! made after an Esc waits until that is settled, or it would be stopped too.
//!
//! Another computer's show has no part in this: its presses, its panic too, go on its one connection as
//! they are made.

use std::collections::{HashMap, HashSet, VecDeque};

use openlab_core::Hotkey;
use openlab_core::protocol::{
    ClientMessage, DocId, HotkeyPhase, OkBody, Outcome, RequestId, ResultData, TransportAction,
};

use crate::applog;
use crate::client::{Call, Client, Doc, DocKey, Failure, Given, Report};
use crate::session::{APP, ConnId};

/// A message by the connection it went on.
type Sent = (ConnId, RequestId);

/// Where the engine carried something out, in each workspace's order of events.
type Acted = Vec<(DocId, u64)>;

/// The starts and Escs whose order in the engine is not known yet, as they were pressed.
#[derive(Debug, Default)]
struct Order(Vec<Entry>);

#[derive(Debug)]
struct Entry {
    sent: Sent,
    /// `None`: a start. An Esc: the workspaces it was sent to again.
    again: Option<HashSet<DocId>>,
    acted: Option<Acted>,
    /// Its answer is overdue: nothing waits for it, though it is still compared if it comes.
    late: bool,
}

impl Order {
    fn pressed(&mut self, sent: Sent, is_esc: bool) {
        self.0.push(Entry {
            sent,
            again: is_esc.then(HashSet::new),
            acted: None,
            late: false,
        });
        self.prune();
    }

    /// The engine's answer came. The workspaces to which an Esc is to be sent again, once for each time:
    /// they have a start that was pressed before that Esc and carried out after it. (With the same `seq`
    /// the later one changed nothing, so once more does no harm.)
    fn acted(&mut self, sent: Sent, acted: Acted) -> Vec<DocId> {
        if let Some(entry) = self.0.iter_mut().find(|e| e.sent == sent) {
            entry.acted = Some(acted);
        }
        let mut stop = Vec::new();
        for at in 0..self.0.len() {
            let (before, rest) = self.0.split_at_mut(at);
            let Some(Entry {
                again: Some(again),
                acted: Some(esc),
                ..
            }) = rest.first_mut()
            else {
                continue;
            };
            let starts = before.iter().filter(|e| e.again.is_none());
            for (doc, start) in starts.flat_map(|e| e.acted.iter().flatten()) {
                let after = esc.iter().any(|(d, esc)| d == doc && start >= esc);
                if after && again.insert(*doc) {
                    stop.push(*doc);
                }
            }
        }
        self.prune();
        stop
    }

    /// It was refused, or can no longer be read.
    fn gone(&mut self, which: impl Fn(Sent) -> bool) {
        self.0.retain(|e| !which(e.sent));
        self.prune();
    }

    /// An Esc goes out once more, in its old place.
    fn resent(&mut self, old: Sent, new: Sent) {
        if let Some(entry) = self.0.iter_mut().find(|e| e.sent == old) {
            entry.sent = new;
        }
    }

    fn overdue(&mut self, sent: Sent) {
        if let Some(entry) = self.0.iter_mut().find(|e| e.sent == sent) {
            entry.late = true;
        }
    }

    /// Whether every Esc and every start before one is answered, or overdue.
    fn is_settled(&self) -> bool {
        let last = self.0.iter().rposition(|e| e.again.is_some());
        let upto = last.map_or(0, |at| at + 1);
        (self.0.iter().take(upto)).all(|e| e.acted.is_some() || e.late)
    }

    /// Forgets what is answered and has nothing left to be compared with.
    fn prune(&mut self) {
        let answered: Vec<(bool, bool)> = (self.0.iter())
            .map(|e| (e.again.is_some(), e.acted.is_some()))
            .collect();
        let mut at = 0;
        self.0.retain(|_| {
            let (before, rest) = answered.split_at(at);
            at += 1;
            let Some(((is_esc, done), after)) = rest.split_first() else {
                return false;
            };
            let waits = |others: &[(bool, bool)]| others.iter().any(|(esc, d)| esc != is_esc && !d);
            !done || waits(if *is_esc { before } else { after })
        });
    }
}

/// What was fired and is not settled.
#[derive(Default)]
pub(crate) struct Presses {
    order: Order,
    /// Each Esc whose answer has not been looked at, and whether it was sent a second time because the
    /// app's connection was gone.
    escs: Vec<(Sent, Call, bool)>,
    /// The Escs sent again behind a start.
    again: Vec<Call>,
    /// The presses made since, in order.
    waiting: VecDeque<Waiting>,
    /// The last thing fired on each connection.
    last: HashMap<ConnId, RequestId>,
    /// The cue hotkeys pressed so far.
    hotkeys: u64,
}

struct Waiting {
    fired: Fired,
    call: Call,
}

enum Fired {
    Transport {
        doc: DocKey,
        action: TransportAction,
        /// Its number for the list GO is on, counted as it was pressed.
        sent: Option<u64>,
    },
    Hotkey {
        hotkey: Hotkey,
        phase: HotkeyPhase,
        front: Option<DocKey>,
        /// Its number in every workspace's store, counted as it was pressed.
        nr: u64,
    },
}

impl Presses {
    /// `message` goes out on `conn`. `ours`: to a show of this computer.
    pub(crate) fn sent(&mut self, sent: Sent, message: &ClientMessage, ours: bool) {
        let start = match message {
            ClientMessage::Transport { action, .. } => starts(action),
            ClientMessage::Hotkey { phase, .. } => *phase == HotkeyPhase::Down,
            ClientMessage::Panic { .. } => false,
            _ => return,
        };
        self.last.insert(sent.0, sent.1);
        if start && ours {
            self.order.pressed(sent, false);
        }
    }

    /// The connection is gone, and what the engine had not read of it.
    pub(crate) fn dropped(&mut self, conn: ConnId) {
        self.last.remove(&conn);
        // An Esc of its may be sent once more, in its place.
        let escs: Vec<Sent> = self.escs.iter().map(|(sent, ..)| *sent).collect();
        self.order
            .gone(|sent| sent.0 == conn && !escs.contains(&sent));
    }

    pub(crate) fn overdue(&mut self, sent: Sent) {
        self.order.overdue(sent);
    }

    fn is_settled(&self) -> bool {
        self.escs.is_empty() && self.again.is_empty() && self.order.is_settled()
    }
}

impl Client {
    /// A transport action of the operator's, in the order pressed. A refusal goes to the window's
    /// footer. A stop of the whole workspace goes at once and calls off what waits to act there.
    pub fn transport(&mut self, doc: DocKey, action: TransportAction) -> Call {
        if stops_everything(&action) {
            self.call_off(Some(doc));
        } else if !self.presses.is_settled()
            && let Some(d) = self.doc_mut(doc).filter(|d| !d.is_remote())
        {
            let sent = Some(d.store.transport_sent(&action));
            return self.wait(Fired::Transport { doc, action, sent });
        }
        self.send_transport(doc, action, Given::default())
    }

    /// A cue hotkey went down or up, for every workspace's cues. `front`: the workspace the keys are
    /// in, whose connection the next GO goes on too.
    pub fn hotkey(&mut self, hotkey: &Hotkey, phase: HotkeyPhase, front: Option<DocKey>) {
        self.presses.hotkeys += 1;
        let nr = self.presses.hotkeys;
        for doc in self.own_docs_mut() {
            doc.store.hotkey_sent(nr);
        }
        let fired = Fired::Hotkey {
            hotkey: hotkey.clone(),
            phase,
            front,
            nr,
        };
        if self.presses.is_settled() {
            let call = Call::default();
            self.send_fired(Waiting { fired, call });
        } else {
            self.wait(fired);
        }
    }

    /// Esc: every workspace open here panics; a second one while they fade stops at once. Sent before
    /// this returns; what waits is called off.
    pub fn panic(&mut self) {
        self.call_off(None);
        let (sent, call) = self.send_panic(APP);
        self.presses.order.pressed(sent, true);
        self.presses.escs.push((sent, call, false));
        self.advance_panics();
    }

    fn send_panic(&mut self, conn: ConnId) -> (Sent, Call) {
        let mut sent = RequestId(0);
        let call = self.ask(conn, Report::No, |id| {
            sent = id;
            ClientMessage::Panic { id }
        });
        ((conn, sent), call)
    }

    fn wait(&mut self, fired: Fired) -> Call {
        let call = Call::default();
        self.presses.waiting.push_back(Waiting {
            fired,
            call: call.clone(),
        });
        call
    }

    fn send_fired(&mut self, Waiting { fired, call }: Waiting) {
        match fired {
            Fired::Transport { doc, action, sent } => {
                let given = Given {
                    call,
                    sent,
                    hotkey: None,
                };
                self.send_transport(doc, action, given);
            }
            Fired::Hotkey {
                hotkey: Hotkey { key, modifiers },
                phase,
                front,
                nr,
            } => {
                let conn = self.press_conn(front);
                let given = Given {
                    call,
                    sent: None,
                    hotkey: Some(nr),
                };
                self.ask_given(conn, Report::All, given, |id| ClientMessage::Hotkey {
                    id,
                    key,
                    modifiers,
                    phase,
                });
            }
        }
    }

    /// Everything in `only` (`None`: in every workspace) is about to be stopped: what waits to act there
    /// is called off, or it would play in a stopped show. Playhead moves, and a hotkey that also acts
    /// in other workspaces, go now, ahead of the stop.
    fn call_off(&mut self, only: Option<DocKey>) {
        for one in std::mem::take(&mut self.presses.waiting) {
            let goes = match &one.fired {
                Fired::Transport { doc, .. } if only.is_some_and(|k| k != *doc) => {
                    self.presses.waiting.push_back(one);
                    continue;
                }
                Fired::Transport { action, .. } => moves_playhead(action),
                Fired::Hotkey { .. } => only.is_some(),
            };
            if goes {
                self.send_fired(one);
                continue;
            }
            applog::log("a press not sent yet was called off by a stop of everything");
            if let Fired::Transport {
                doc,
                sent: Some(sent),
                ..
            } = one.fired
                && let Some(d) = self.doc_mut(doc)
            {
                d.store.transport_answered(sent, None);
            }
            if let Fired::Hotkey { nr, .. } = one.fired {
                self.hotkey_answered(Some(nr), &Err(Failure::CalledOff));
            }
            one.call.answer(Err(Failure::CalledOff));
        }
    }

    /// The connected connections of the shows open on this computer: no hotkey reaches another's.
    fn own_conns(&self) -> impl Iterator<Item = ConnId> + '_ {
        let own = self.docs().iter();
        own.filter(|d| !d.is_remote() && self.is_bound(d.key))
            .map(|d: &Doc| d.conn)
    }

    /// The connection a hotkey goes on. The engine reads each on its own, so a hotkey could be read
    /// before the GO sent ahead of it on another: it goes on the one whose last press is unanswered,
    /// else the front workspace's, else any; the app's own takes it with no workspace open.
    fn press_conn(&self, front: Option<DocKey>) -> ConnId {
        let own: Vec<ConnId> = self.own_conns().collect();
        let awaits = |conn: &ConnId| {
            let last = self.presses.last.get(conn);
            last.is_some_and(|id| self.awaits(*conn, *id))
        };
        let front = front.and_then(|k| self.doc(k)).map(|d| d.conn);
        let front_of = |some: &[ConnId]| {
            let here = some.iter().find(|c| Some(**c) == front);
            here.or(some.first()).copied()
        };
        let waiting: Vec<ConnId> = own.iter().copied().filter(awaits).collect();
        front_of(&waiting).or(front_of(&own)).unwrap_or(APP)
    }

    /// An answer of the engine's, one that comes after its deadline too: it may show that a start was
    /// carried out after the Esc pressed behind it, and that Esc then goes to its workspace again.
    pub(crate) fn press_answered(&mut self, sent: Sent, outcome: &Outcome) {
        let acted = match outcome {
            Outcome::Ok(OkBody { data, .. }) => match data {
                Some(ResultData::Acted { docs }) => docs.iter().map(|d| (d.doc, d.seq)).collect(),
                Some(ResultData::Transport { seq }) => {
                    let doc = self.docs().iter().find(|d| d.conn == sent.0);
                    doc.map(|d| (d.id, *seq)).into_iter().collect()
                }
                _ => return,
            },
            Outcome::Error(_) => return self.presses.order.gone(|s| s == sent),
        };
        self.stop_again(sent, acted);
    }

    /// An answer that cannot be read: as late as can be, so that no start is left playing.
    pub(crate) fn press_unreadable(&mut self, sent: Sent) {
        let own = self.docs().iter().filter(|d| !d.is_remote());
        let is_esc = self.presses.escs.iter().any(|(esc, ..)| *esc == sent);
        let seq = if is_esc { 0 } else { u64::MAX };
        let acted = own.map(|d| (d.id, seq)).collect();
        self.stop_again(sent, acted);
    }

    fn stop_again(&mut self, sent: Sent, acted: Acted) {
        for doc in self.presses.order.acted(sent, acted) {
            let own = self.docs().iter().find(|d| d.id == doc && !d.detached);
            if let Some(conn) = own.map(|d| d.conn) {
                let call = self.ask(conn, Report::Log, |id| ClientMessage::Transport {
                    id,
                    action: TransportAction::PANIC,
                });
                self.presses.again.push(call);
            }
        }
    }

    /// Looks after the Escs that are out, then sends what was pressed since once all is settled.
    pub(crate) fn advance_panics(&mut self) {
        for (sent, mut call, mut again) in std::mem::take(&mut self.presses.escs) {
            let mut answer = call.take();
            let mut now = sent;
            if let Some(Err(Failure::NotConnected | Failure::Disconnected)) = &answer
                && !again
            {
                // A second panic only cuts the fade short; a lost one leaves the show playing.
                let conn = self.press_conn(None);
                if conn != APP {
                    again = true;
                    (now, call) = self.send_panic(conn);
                    self.presses.order.resent(sent, now);
                    answer = call.take();
                }
            }
            match answer {
                None => self.presses.escs.push((now, call, again)),
                Some(Ok(_) | Err(Failure::Unreadable(_))) => {}
                Some(Err(failure)) => {
                    if failure != Failure::Timeout {
                        self.presses.order.gone(|s| s == now);
                    }
                    self.report(APP, Report::All, &failure);
                }
            }
        }
        self.presses.again.retain(|call| call.take().is_none());
        if self.presses.is_settled() {
            for one in std::mem::take(&mut self.presses.waiting) {
                self.send_fired(one);
            }
        }
    }
}
/// Everything in the workspace stops at once or fades out.
fn stops_everything(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::Panic { .. }
            | TransportAction::StopAll
            | TransportAction::HardStopAll
            | TransportAction::ResetAll
    )
}

/// Moves a playhead and does no more.
fn moves_playhead(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::SetPlayhead { .. }
            | TransportAction::SetPlayheadByNumber { .. }
            | TransportAction::PlayheadNext { .. }
            | TransportAction::PlayheadPrevious { .. }
            | TransportAction::PlayheadNextSequence { .. }
            | TransportAction::PlayheadPreviousSequence { .. }
    )
}

/// Can set a cue going that nothing had going before: read by the engine after a stop of everything,
/// it would play on.
pub(crate) fn starts(action: &TransportAction) -> bool {
    match action {
        TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::GoSeen { .. }
        | TransportAction::Start { .. }
        | TransportAction::StartList { .. }
        | TransportAction::PlaylistGo { .. }
        | TransportAction::Preview { .. } => true,
        TransportAction::Batch { actions } => actions.iter().any(starts),
        // A resume, a seek or a key let go finds nothing left to act on.
        TransportAction::Panic { .. }
        | TransportAction::StopAll
        | TransportAction::HardStopAll
        | TransportAction::PanicCue { .. }
        | TransportAction::PauseAll
        | TransportAction::ResumeAll
        | TransportAction::ResetAll
        | TransportAction::SetPlayhead { .. }
        | TransportAction::SetPlayheadByNumber { .. }
        | TransportAction::PlayheadNext { .. }
        | TransportAction::PlayheadPrevious { .. }
        | TransportAction::PlayheadNextSequence { .. }
        | TransportAction::PlayheadPreviousSequence { .. }
        | TransportAction::Stop { .. }
        | TransportAction::HardStop { .. }
        | TransportAction::Pause { .. }
        | TransportAction::PlaylistNext { .. }
        | TransportAction::PlaylistPrevious { .. }
        | TransportAction::Resume { .. }
        | TransportAction::Load { .. }
        | TransportAction::Seek { .. }
        | TransportAction::Scrub { .. }
        | TransportAction::Reset { .. }
        | TransportAction::RevertFade { .. }
        | TransportAction::TriggerReleased { .. }
        | TransportAction::ListTriggerReleased { .. }
        | TransportAction::StopPreview { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: DocId = DocId(0);
    const B: DocId = DocId(1);

    fn sent(n: u64) -> Sent {
        (ConnId(n), RequestId(n))
    }

    /// Setting the cue a playlist is on can start one that does not run; moving one on cannot.
    #[test]
    fn a_playlist_told_its_cue_counts_as_a_start() {
        let (cue, child) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
        let (cue, child) = (openlab_core::CueId(cue), openlab_core::CueId(child));
        assert!(starts(&TransportAction::PlaylistGo { cue, child }));
        assert!(!starts(&TransportAction::PlaylistNext { cue }));
    }

    /// A GO and an Esc behind it, answered in either order: the numbers alone say whether the Esc has
    /// to go again.
    #[test]
    fn a_start_carried_out_after_the_esc_behind_it_is_stopped_whichever_answer_comes_first() {
        for (start, esc, again) in [(4, 5, false), (6, 5, true), (5, 5, true)] {
            for start_first in [true, false] {
                let mut order = Order::default();
                order.pressed(sent(1), false);
                order.pressed(sent(2), true);
                assert!(!order.is_settled());
                let mut answers = [(sent(1), start), (sent(2), esc)];
                if !start_first {
                    answers.reverse();
                }
                let [first, second] = answers.map(|(sent, seq)| (sent, vec![(A, seq)]));
                assert!(order.acted(first.0, first.1).is_empty());
                assert!(!order.is_settled());
                let stopped = order.acted(second.0, second.1);
                let wanted: &[DocId] = if again { &[A] } else { &[] };
                assert_eq!(stopped, wanted, "{start} {esc} {start_first}");
                assert!(order.is_settled() && order.0.is_empty());
            }
        }
    }

    /// Esc twice: each that was carried out before the start goes again, so two still cut at once; one
    /// carried out after it has stopped it, and hides nothing of the other.
    #[test]
    fn each_esc_carried_out_before_the_start_goes_again() {
        for (start, times) in [(4, 0), (6, 1), (9, 2)] {
            for order_of_answers in [[1, 2, 3], [3, 2, 1], [2, 1, 3], [2, 3, 1]] {
                let mut order = Order::default();
                order.pressed(sent(1), false);
                order.pressed(sent(2), true);
                order.pressed(sent(3), true);
                let mut stopped = Vec::new();
                for n in order_of_answers {
                    let seq = [start, 5, 7][n as usize - 1];
                    stopped.extend(order.acted(sent(n), vec![(A, seq)]));
                }
                assert_eq!(stopped, vec![A; times], "{start} {order_of_answers:?}");
                assert!(order.0.is_empty());
            }
        }
    }

    /// A hotkey acts in every workspace, each with numbers of its own; a start pressed after the Esc is
    /// no business of that Esc's; one refused, overdue or lost holds nothing up.
    #[test]
    fn workspaces_are_compared_apart_and_a_later_start_never() {
        let mut order = Order::default();
        order.pressed(sent(1), false);
        order.pressed(sent(2), true);
        order.pressed(sent(3), false);
        assert!(order.acted(sent(3), vec![(A, 99)]).is_empty());
        assert!(order.acted(sent(2), vec![(A, 5), (B, 50)]).is_empty());
        assert_eq!(order.acted(sent(1), vec![(A, 4), (B, 51)]), [B]);
        assert!(order.0.is_empty());

        order.pressed(sent(1), false);
        order.pressed(sent(2), true);
        assert!(order.acted(sent(2), vec![(A, 5)]).is_empty());
        order.overdue(sent(1));
        assert!(order.is_settled(), "nothing waits for it");
        assert_eq!(order.acted(sent(1), vec![(A, 6)]), [A], "but it is stopped");

        order.pressed(sent(1), false);
        order.pressed(sent(2), true);
        assert!(order.acted(sent(2), vec![(A, 5)]).is_empty());
        order.gone(|s| s == sent(1));
        assert!(order.0.is_empty());
    }
}
