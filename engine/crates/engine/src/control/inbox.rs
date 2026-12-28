// SPDX-License-Identifier: GPL-3.0-or-later

//! The control thread's inbox and its outbound channel (a crossbeam-channel
//! inbox in, a broadcast to the network out).
//!
//! Replies and broadcasts travel on tokio channels: the network layer's tasks wait on them
//! without a thread of their own, and sending from the (synchronous) control thread never
//! blocks (`UnboundedSender::send`, `Sender::try_send`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use openlab_audio::{MediaError, Preloaded, Probed, Waveform, WaveformError, WaveformPartial};
use openlab_core::protocol::{ClientMessage, LogLevel, ServerMessage, Timing};
use tokio::sync::mpsc::{self, error::TrySendError};

use crate::osc::events::ShowEvent;

/// One [`Inbox::OscReceived`] waiting in the inbox: counted from when the OSC task takes it until
/// the control thread is done with it (or the inbox is dropped), so a peer flooding the OSC port
/// cannot queue show-log work without bound while the control thread is behind.
#[derive(Debug)]
pub struct OscLogTicket(Arc<AtomicUsize>);

impl OscLogTicket {
    /// A ticket on `waiting` if fewer than `max` are out; `None`: the control thread is behind.
    pub fn take(waiting: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        waiting
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < max).then_some(n + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(waiting)))
    }
}

impl Default for OscLogTicket {
    /// A ticket counted on a counter of its own.
    fn default() -> Self {
        Self(Arc::new(AtomicUsize::new(1)))
    }
}

impl Drop for OscLogTicket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What the sender of an OSC message is told once it is done: put in by the control loop, null for a bare
/// `ok`, and read by the OSC side when the `result` comes.
pub type OscAnswer = Arc<OnceLock<serde_json::Value>>;

/// The rights the OSC side judged the sender of a stop by. Its copy of the show follows the edits and can
/// be far behind them, so the control loop judges again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscJudged {
    /// The passcode table in force.
    pub access: openlab_core::OscAccess,
    /// The sender's rights by it.
    pub rights: openlab_core::OscRights,
}

impl OscJudged {
    /// Whether the sender may still stop what plays under `settings`. A change that ends the sessions
    /// leaves it the rights of a peer without a passcode.
    pub(super) fn may_stop(&self, settings: &openlab_core::WorkspaceSettings) -> bool {
        let access = crate::net::access_in_force(settings);
        let rights = if crate::net::access_changed(&self.access, access) {
            access.no_passcode
        } else {
            self.rights
        };
        rights.allows(openlab_core::OscRight::Control)
    }
}

/// Everything that wakes the control thread besides its timers.
#[derive(Debug)]
pub enum Inbox {
    /// A client message, already decoded and authenticated by the network layer. Every
    /// `command`, `transport`, `undo`, `redo` and `request` is answered on `reply` with exactly
    /// one `result` (a `snapshot` request also gets its `snapshot` there first); broadcasts go
    /// to the outbound channel.
    ///
    /// Addressed to the first open doc: the engine's tests and the offline driver. (The OSC
    /// listeners send [`Inbox::Osc`], to each doc.)
    Client {
        message: ClientMessage,
        reply: ReplyTx,
    },
    /// A message on a WebSocket connection: one bound to `doc` (`hello { workspace }`),
    /// or the app connection (`None`), which may send only the app-scope messages. Answered as
    /// [`Inbox::Client`] is.
    Conn {
        doc: Option<super::DocId>,
        message: ClientMessage,
        /// Until when its sender waits for the answer to a press.
        timing: Option<Timing>,
        reply: ReplyTx,
    },
    /// A message for `doc` that came over OSC, answered as [`Inbox::Conn`] is.
    Osc {
        doc: super::DocId,
        message: ClientMessage,
        /// The input switch its sender comes under.
        input: crate::osc::OverrideSwitch,
        /// For a stop of everything: refused where its sender may not stop the show any more.
        judged: Option<Box<OscJudged>>,
        reply: ReplyTx,
    },
    /// A message over OSC for the active list of `doc` or the cue at its playhead, worked out in its
    /// turn (`here`). Answered as a request is.
    OscHere {
        doc: super::DocId,
        id: openlab_core::protocol::RequestId,
        here: Box<crate::osc::Here>,
        /// The input switch its sender comes under.
        input: crate::osc::OverrideSwitch,
        /// Who sent it, for the show log.
        source: String,
        /// What its sender is told once it is done; left empty: nothing.
        answer: OscAnswer,
        reply: ReplyTx,
    },
    /// Stops of cues that wait at the OSC listener, for the sake of what sounds: heard as this arrives,
    /// and nothing else; not at all if their sender may not stop them any more. An
    /// [`Inbox::OscHushOver`] with this `id` follows them.
    OscHush {
        doc: super::DocId,
        id: openlab_core::protocol::RequestId,
        stops: Vec<crate::osc::Here>,
        judged: Option<Box<OscJudged>>,
    },
    /// The messages of an [`Inbox::OscHush`] were sent on, or dropped.
    OscHushOver {
        doc: super::DocId,
        id: openlab_core::protocol::RequestId,
    },
    /// One Override Controls switch set over OSC (`/overrides/...`), answered on `reply` as a
    /// request is.
    Override {
        id: openlab_core::protocol::RequestId,
        switch: crate::osc::OverrideSwitch,
        enabled: bool,
        reply: ReplyTx,
    },
    /// A probe worker's answer (internal feedback), for the doc whose catalog asked: the loop
    /// drops it if that doc has closed since.
    Probe(super::DocId, ProbeAnswer),
    /// The device thread's answer (internal feedback).
    Device(super::devices::OutputKey, super::devices::DeviceAnswer),
    /// A network worker's answer: a message that could not be sent, a host look-up done
    /// (internal feedback), for the doc that sent it (dropped
    /// if it has closed since).
    Net(super::DocId, super::netout::NetAnswer),
    /// The waveform reader's answer for doc `doc`'s read `ticket` (AUD-14): the loop starts the
    /// next read, and drops the answer if the doc has closed since.
    Waveform {
        doc: super::DocId,
        ticket: u64,
        result: Result<Arc<Waveform>, WaveformError>,
    },
    /// An overview of the start of the file read `ticket` is still reading (AUD-14), from the
    /// waveform reader. Dropped when the ticket is no longer waited on.
    WaveformPartial {
        doc: super::DocId,
        ticket: u64,
        partial: Arc<WaveformPartial>,
    },
    /// The effect chain doc `doc` asked for as `ticket` (internal feedback). Dropped when nobody
    /// waits for it any more.
    Chain {
        doc: super::DocId,
        ticket: u64,
        chain: super::chain_builder::BuiltChain,
    },
    /// The document worker's answer to an open or a recovery scan (internal feedback).
    /// One read runs at a time engine-wide, so its ticket names
    /// the request, and the request the doc.
    Doc(super::docs::DocAnswer),
    /// A copy of media into a show folder is done (internal feedback); one runs at a time, so
    /// its ticket names it.
    Copy(super::copy_media::CopyAnswer),
    /// The templates thread's answer.
    Template(super::templates::TemplateAnswer),
    /// The media watch's findings (internal feedback). One
    /// watch serves every doc: its events name files, and the loop hands each to the docs that
    /// watch it.
    Watch(super::watch::WatchAnswer),
    /// A log entry from another thread (the network layer), sent out like the loop's own.
    Log { level: LogLevel, message: String },
    /// An input from a client or OSC peer is about to arrive: sent by the network layer just
    /// before it, so the show log shows what triggered a GO and from where (DX-02).
    Trigger { source: String, detail: String },
    /// OSC messages arrived from one peer in one datagram or stream read, each as its address
    /// and arguments, whatever became of it (internal feedback from the OSC task, sent only while
    /// an open workspace logs OSC input). At most `MAX_RECEIVED_LISTED_PER_CALL` are listed;
    /// `more` counts the rest. The ticket bounds how many of these wait in the inbox.
    OscReceived {
        source: String,
        messages: Vec<String>,
        more: u64,
        ticket: OscLogTicket,
    },
    /// The OSC task took a message for doc `doc`'s capture wait `capture` (internal feedback):
    /// its address, without any `/workspace/{id}` prefix. Dropped unless that wait is still the
    /// doc's.
    OscCaptured {
        doc: super::DocId,
        capture: u64,
        address: String,
    },
    /// The MIDI thread's report: device lists, received messages, failed sends (TRG-02,
    /// CT-31).
    Midi(super::midi::MidiNews),
    /// The audio input thread's answer (internal feedback).
    Input(super::inputs::InputAnswer),
    /// The stage host supervisor's report (video output).
    Stage(crate::stage::StageEvent),
    /// The same of the auditions' stage host (PB-09), and which of its supervisors said it.
    AuditionStage(u64, crate::stage::StageEvent),
    /// An app connection (one bound to no workspace) said `hello`, naming its process `pid` if it
    /// gave one: the stages are up again if they were down for want of an app, and a click on a
    /// stage brings that app forward.
    AppConnected { pid: Option<u32> },
    /// The last app connection ended, by a quit or a crash: the operator's monitor windows go
    /// with the app, and every stage's window comes down until an app connects again (cues play
    /// on unseen).
    AppsGone,
    /// From another computer joined to a show here, or asking to join: queued as it comes and
    /// acted on at the next tick (`guests`).
    Guest(super::guests::GuestMail),
    /// From the relay of other computers' shows.
    Hosts(super::hosts::HostMail),
    /// A request about this computer on a connection bound to another computer's show: carried
    /// out if it is one of the app-scope ones, and `host_only` otherwise.
    BesideRemote {
        message: ClientMessage,
        reply: ReplyTx,
    },
    /// Stop the control loop.
    Shutdown,
}

/// What a probe worker found out.
#[derive(Debug)]
pub enum ProbeAnswer {
    Probed {
        key: String,
        ticket: u64,
        result: Result<(PathBuf, Probed), MediaError>,
        /// The file at the path as the probe began, if it could be told.
        file: Option<super::watch::Fingerprint>,
    },
    Preloaded {
        key: String,
        ticket: u64,
        result: Result<Arc<Preloaded>, MediaError>,
    },
    /// A Video cue's file: what the stage host's probe found (`Ok` is a video or a still).
    Pictured {
        key: String,
        ticket: u64,
        result: Result<(PathBuf, openlab_core::video_probe::ProbeReport), MediaError>,
        /// The file at the path as the probe began, if it could be told.
        file: Option<super::watch::Fingerprint>,
        /// A video's sound tracks as the audio decoder probed them (none: no sound).
        sound: Vec<openlab_audio::MovieSound>,
    },
}

/// One broadcast and the doc it is about: `doc: None` is the engine's own (`log`, `log_entry`,
/// `status`) and goes to every connection; a doc's goes to the connections bound to it. The
/// `workspaces` list goes to the app connections whatever `doc` says.
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub doc: Option<super::DocId>,
    pub message: ServerMessage,
}

impl Outgoing {
    /// An engine-wide message.
    pub fn all(message: ServerMessage) -> Self {
        Self { doc: None, message }
    }

    /// A message about doc `doc`.
    pub fn doc(doc: super::DocId, message: ServerMessage) -> Self {
        Self {
            doc: Some(doc),
            message,
        }
    }
}

/// What the outbound channel carries, in the order it was made.
#[derive(Clone, Debug)]
pub enum Sent {
    News(Outgoing),
    /// For the OSC remotes that listen; no client of the engine's is told.
    Event {
        doc: super::DocId,
        event: ShowEvent,
    },
}

impl Sent {
    /// The doc it is about; `None`: the engine.
    pub fn doc(&self) -> Option<super::DocId> {
        match self {
            Self::News(out) => out.doc,
            Self::Event { doc, .. } => Some(*doc),
        }
    }

    /// What every client is told; `None`: an event.
    pub fn news(self) -> Option<Outgoing> {
        match self {
            Self::News(out) => Some(out),
            Self::Event { .. } => None,
        }
    }
}

impl From<Outgoing> for Sent {
    fn from(out: Outgoing) -> Self {
        Self::News(out)
    }
}

/// Messages for every client. Bounded, so a stalled network thread cannot grow the engine's
/// memory. Meters and progress are dropped first (once the channel is half full: the next ones
/// replace them anyway). Sequenced messages (`runtime`, `model_changed`) that do not fit are
/// dropped and counted; the client sees the gap in `seq`/`revision` and asks for a snapshot
/// (docs/protocol.md, "Ordering and gaps"). State messages without a sequence (`document`, `warnings`) are never
/// lost silently: the caller resends the latest once there is room ([`Outbound::send_state`]).
pub struct Outbound {
    tx: OutboundTx,
    dropped: u64,
    lossy_dropped: u64,
}

/// Outbound messages that can wait for the network thread before one is dropped.
pub const OUTBOUND_CAPACITY: usize = 4096;

/// Where the control loop answers one client.
pub type ReplyTx = mpsc::UnboundedSender<ServerMessage>;
pub type ReplyRx = mpsc::UnboundedReceiver<ServerMessage>;

/// A reply channel. Unbounded: a client has at most a bounded number of requests in flight
/// (the network layer stops reading beyond that), and each gets a bounded number of replies.
pub fn reply_channel() -> (ReplyTx, ReplyRx) {
    mpsc::unbounded_channel()
}

/// The control loop's side of the broadcast channel.
pub type OutboundTx = mpsc::Sender<Sent>;
pub type OutboundRx = mpsc::Receiver<Sent>;

/// The broadcast channel, holding `capacity` messages (at least one).
pub fn outbound_channel(capacity: usize) -> (OutboundTx, OutboundRx) {
    mpsc::channel(capacity.max(1))
}

/// Whether at least half of the room for broadcasts is taken.
pub(crate) fn is_half_full(tx: &OutboundTx) -> bool {
    let max = tx.max_capacity();
    max.saturating_sub(tx.capacity()) * 2 >= max
}

impl Outbound {
    pub fn new(tx: OutboundTx) -> Self {
        Self {
            tx,
            dropped: 0,
            lossy_dropped: 0,
        }
    }

    /// A sequenced or log message, about `doc` (`None`: the engine's).
    pub fn send(&mut self, doc: Option<super::DocId>, message: ServerMessage) {
        if self.offer(Outgoing { doc, message }).is_err() {
            self.dropped += 1;
        }
    }

    /// Meters and progress: dropped while the channel is half full, to keep room for the rest.
    pub fn send_lossy(&mut self, doc: Option<super::DocId>, message: ServerMessage) -> bool {
        if self.try_lossy(doc, message).is_err() {
            self.lossy_dropped += 1;
            return false;
        }
        true
    }

    /// The rule of [`Outbound::send_lossy`], handing a dropped message back and not counting
    /// it: for `log_entry`, whose losses the client sees in its `seq` and the caller offers
    /// again. (Counting them would make the "not keeping up" notice, itself a pushed record,
    /// report its own loss.)
    pub fn try_lossy(
        &mut self,
        doc: Option<super::DocId>,
        message: ServerMessage,
    ) -> Result<(), ServerMessage> {
        if is_half_full(&self.tx) {
            return Err(message);
        }
        match self.tx.try_send(Outgoing { doc, message }.into()) {
            Err(TrySendError::Full(Sent::News(m))) => Err(m.message),
            Ok(()) | Err(_) => Ok(()),
        }
    }

    /// An event for the OSC remotes that listen: dropped, as meters are, while the channel is half
    /// full, so no number of them takes the place of a sequenced message. `false`: it was.
    pub fn event(&self, doc: super::DocId, event: ShowEvent) -> bool {
        !is_half_full(&self.tx)
            && !matches!(
                self.tx.try_send(Sent::Event { doc, event }),
                Err(TrySendError::Full(_))
            )
    }

    /// A state message about `doc`; `false` if it did not fit and must be sent again later.
    pub fn send_state(&mut self, doc: Option<super::DocId>, message: ServerMessage) -> bool {
        self.offer(Outgoing { doc, message }).is_ok()
    }

    /// Whether a message would fit now.
    pub fn has_room(&self) -> bool {
        self.tx.capacity() > 0
    }

    fn offer(&mut self, message: Outgoing) -> Result<(), ()> {
        match self.tx.try_send(message.into()) {
            // Nobody listens (no network layer yet): nothing to lose.
            Ok(()) | Err(TrySendError::Closed(_)) => Ok(()),
            Err(TrySendError::Full(_)) => Err(()),
        }
    }

    /// Sequenced and log messages dropped because the channel was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Meters and progress messages dropped.
    pub fn lossy_dropped(&self) -> u64 {
        self.lossy_dropped
    }
}

/// Answers one client: a reply that cannot be delivered (the client went away) is dropped.
pub fn reply(to: &ReplyTx, message: ServerMessage) {
    let _ = to.send(message);
}
