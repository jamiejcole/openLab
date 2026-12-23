// SPDX-License-Identifier: GPL-3.0-or-later

//! The order of what the operator fires. A press is sent as it is made, on its workspace's connection,
//! so a stop of one workspace is read after the GO before it. Esc is the exception: the engine stops
//! reading a connection with many messages unanswered, so on a workspace's it would wait behind the
//! edits of a drag. It goes on the app's own connection, and never waits.
//!
//! There it can overtake a start sent before it, which would then play on: once the engine has answered
//! it, each workspace whose start is still unanswered gets a panic of its own behind that start. Not
//! sooner, as a second panic during the fade stops everything hard. A press made after an Esc waits
//! until that Esc is answered: read before it, it would be stopped by it.
//!
//! Another computer's show has no part in this: its presses, its panic too, go on its one connection as
//! they are made.

use std::collections::{HashMap, VecDeque};

use openlab_core::Hotkey;
use openlab_core::protocol::{ClientMessage, HotkeyPhase, RequestId, TransportAction};

use crate::applog;
use crate::client::{Call, Client, Doc, DocKey, Failure, Given, Report};
use crate::session::{APP, ConnId};

/// What was fired and is not settled.
#[derive(Default)]
pub(crate) struct Presses {
    /// Each Esc the engine has not answered.
    panics: Vec<Panic>,
    /// The presses made since, in order.
    waiting: VecDeque<Waiting>,
    /// The starts the engine has not answered, and whether each is in every workspace. One whose
    /// deadline passed stays: the engine may still have to read it.
    starts: HashMap<(ConnId, RequestId), bool>,
    /// The last thing fired on each connection.
    last: HashMap<ConnId, RequestId>,
}

struct Panic {
    call: Call,
    /// The starts it may have overtaken, by their connection.
    started: Vec<(ConnId, Vec<RequestId>)>,
    /// It was sent again on a workspace's connection.
    again: bool,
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
    },
}

impl Presses {
    /// `message` goes out on `conn`.
    pub(crate) fn sent(&mut self, conn: ConnId, id: RequestId, message: &ClientMessage) {
        let everywhere = match message {
            ClientMessage::Transport { action, .. } => starts(action).then_some(false),
            ClientMessage::Hotkey { phase, .. } => (*phase == HotkeyPhase::Down).then_some(true),
            ClientMessage::Panic { .. } => None,
            _ => return,
        };
        self.last.insert(conn, id);
        if let Some(everywhere) = everywhere {
            self.starts.insert((conn, id), everywhere);
        }
    }

    /// The engine answered it, so it has read it.
    pub(crate) fn answered(&mut self, conn: ConnId, id: RequestId) {
        self.starts.remove(&(conn, id));
    }

    /// The connection is gone, and what it had not read with it.
    pub(crate) fn dropped(&mut self, conn: ConnId) {
        self.starts.retain(|(c, _), _| *c != conn);
        self.last.remove(&conn);
    }
}

impl Client {
    /// A transport action of the operator's, in the order pressed. A refusal goes to the window's
    /// footer. A stop of the whole workspace goes at once and calls off what waits to act there.
    pub fn transport(&mut self, doc: DocKey, action: TransportAction) -> Call {
        if stops_everything(&action) {
            self.call_off(Some(doc));
        } else if !self.presses.panics.is_empty()
            && let Some(d) = self.doc_mut(doc).filter(|d| !d.is_remote())
        {
            let sent = Some(d.store.go_list.sent());
            return self.wait(Fired::Transport { doc, action, sent });
        }
        self.send_transport(doc, action, Given::default())
    }

    /// A cue hotkey went down or up, for every workspace's cues. `front`: the workspace the keys are
    /// in, whose connection the next GO goes on too.
    pub fn hotkey(&mut self, hotkey: &Hotkey, phase: HotkeyPhase, front: Option<DocKey>) {
        let fired = Fired::Hotkey {
            hotkey: hotkey.clone(),
            phase,
            front,
        };
        let call = Call::default();
        if self.presses.panics.is_empty() {
            self.send_fired(Waiting { fired, call });
        } else {
            self.presses.waiting.push_back(Waiting { fired, call });
        }
    }

    /// Esc: every workspace open here panics; a second one while they fade stops at once. Sent before
    /// this returns; what waits is called off.
    pub fn panic(&mut self) {
        self.call_off(None);
        let own: Vec<ConnId> = self.own_conns().collect();
        let started = own.into_iter().filter_map(|conn| {
            let ids = self.presses.starts.keys().filter(|(c, _)| *c == conn);
            let ids: Vec<RequestId> = ids.map(|(_, id)| *id).collect();
            (!ids.is_empty()).then_some((conn, ids))
        });
        let started = started.collect();
        let call = self.send_panic(APP);
        self.presses.panics.push(Panic {
            call,
            started,
            again: false,
        });
        self.advance_panics();
    }

    fn send_panic(&mut self, conn: ConnId) -> Call {
        self.ask(conn, Report::No, |id| ClientMessage::Panic { id })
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
                self.send_transport(doc, action, Given { call, sent });
            }
            Fired::Hotkey {
                hotkey: Hotkey { key, modifiers },
                phase,
                front,
            } => {
                let conn = self.press_conn(front);
                self.ask(conn, Report::All, |id| ClientMessage::Hotkey {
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
                d.store.go_list.answered(sent, None);
            }
            one.call.answer(Err(Failure::CalledOff));
        }
    }

    /// The connected connections of the shows open on this computer: a panic on another computer's
    /// stops that show alone, and no hotkey reaches it.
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

    /// Takes in the engine's answers to Esc: stops what it overtook, then sends what was pressed since.
    pub(crate) fn advance_panics(&mut self) {
        if self.presses.panics.is_empty() {
            return;
        }
        for mut panic in std::mem::take(&mut self.presses.panics) {
            let mut answer = panic.call.take();
            if let Some(Err(Failure::NotConnected | Failure::Disconnected)) = &answer
                && !panic.again
            {
                // A second panic only cuts the fade short; a lost one leaves the show playing.
                let conn = self.press_conn(None);
                if conn != APP {
                    panic.again = true;
                    panic.call = self.send_panic(conn);
                    answer = panic.call.take();
                }
            }
            match answer {
                None => self.presses.panics.push(panic),
                Some(answer) => {
                    self.stop_overtaken(panic.started);
                    if let Err(failure) = answer {
                        self.report(APP, Report::All, &failure);
                    }
                }
            }
        }
        if self.presses.panics.is_empty() {
            for one in std::mem::take(&mut self.presses.waiting) {
                self.send_fired(one);
            }
        }
    }

    /// A panic behind each of these starts the engine has still not answered: for its workspace, or for
    /// every one if a hotkey is among them.
    fn stop_overtaken(&mut self, started: Vec<(ConnId, Vec<RequestId>)>) {
        for (conn, ids) in started {
            let left = ids
                .iter()
                .filter_map(|id| self.presses.starts.get(&(conn, *id)));
            let Some(everywhere) = left.copied().reduce(|a, b| a || b) else {
                continue;
            };
            self.ask(conn, Report::Log, |id| {
                if everywhere {
                    ClientMessage::Panic { id }
                } else {
                    let action = TransportAction::Panic;
                    ClientMessage::Transport { id, action }
                }
            });
        }
    }
}

/// Everything in the workspace stops at once or fades out.
fn stops_everything(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::Panic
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
fn starts(action: &TransportAction) -> bool {
    match action {
        TransportAction::Go { .. }
        | TransportAction::GoFrom { .. }
        | TransportAction::Start { .. }
        | TransportAction::StartList { .. }
        | TransportAction::Preview { .. } => true,
        TransportAction::Batch { actions } => actions.iter().any(starts),
        // A resume, a seek or a key let go finds nothing left to act on.
        TransportAction::Panic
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
        | TransportAction::Resume { .. }
        | TransportAction::Load { .. }
        | TransportAction::Seek { .. }
        | TransportAction::Reset { .. }
        | TransportAction::RevertFade { .. }
        | TransportAction::TriggerReleased { .. }
        | TransportAction::ListTriggerReleased { .. }
        | TransportAction::StopPreview { .. } => false,
    }
}
