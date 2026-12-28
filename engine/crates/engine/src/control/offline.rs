// SPDX-License-Identifier: GPL-3.0-or-later

//! The control loop on the offline render driver: the same [`Control`] as
//! on a device, stepped one block at a time into memory, faster than real time. Used by the
//! engine's tests (sample-exact starts, fades, feedback) and for offline renders.
//!
//! Rendering faster than real time means the disk workers may lag behind the render, which a
//! device never allows for long. So before each block the driver waits (blocking, with a
//! timeout) until every playing stream has the frames that block will read and every prepared
//! stream is primed. That makes a render exact and repeatable. The control loop itself never
//! waits: only this driver does, outside [`Control::tick`].
//!
//! Likewise a Video cue's start that waits for its picture's file to open (live, the clock
//! moves on in real time meanwhile) is let through before the next block, so it starts on the
//! sample it was dated. A test of a slow open turns that off ([`OfflineShow::wait_for_pictures`])
//! and moves the stage host's media clock by hand.

use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use openlab_audio::{Mixer, MixerConfig, OfflineRenderer};
use openlab_core::protocol::{
    ClientMessage, ErrorBody, ErrorCode, HotkeyPhase, Outcome, RequestId, ServerMessage,
    TransportAction,
};
use openlab_core::{Hotkey, SampleTime, Workspace};

use super::watch::{WatchAnswer, WatchBatch};
use super::{
    Backend, Control, ControlConfig, ControlError, DocId, DocSource, FinalWrites, Flow, Inbox,
    OUTBOUND_CAPACITY, OutboundRx, Outgoing, Sent, outbound_channel, reply_channel,
};

/// How long the driver waits for a disk worker or a probe before giving up on a block (and
/// counting it in [`OfflineShow::stalls`]).
pub const SETTLE_TIMEOUT: Duration = Duration::from_secs(30);

/// A wait for another thread longer than this is reported on standard error as it ends (the
/// thread, the caller and what was waited for), passing or not: a run that is only slow, where
/// no test fails to say why, still names the waits that took the time.
pub const SLOW_WAIT: Duration = Duration::from_secs(10);
/// Slow-wait reports kept for [`OfflineShow::slow_waits`]; later ones are only written.
const MAX_SLOW_WAITS_KEPT: usize = 64;

pub struct OfflineShow {
    control: Control,
    renderer: OfflineRenderer,
    inbox_tx: Sender<Inbox>,
    inbox: Receiver<Inbox>,
    outbound: OutboundRx,
    block: usize,
    channels: usize,
    capture: Vec<f32>,
    buf: Vec<f32>,
    next_id: u64,
    stalls: u64,
    /// How long each wait for another thread may take ([`SETTLE_TIMEOUT`] unless a test
    /// lengthens it).
    settle_timeout: Duration,
    /// Before each block, wait until no Video cue's start waits for its picture's open.
    wait_pictures: bool,
    /// Waits this long or longer are reported ([`SLOW_WAIT`] unless a test changes it).
    slow_wait: Duration,
    /// The reports of slow waits so far.
    slow_waits: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum OfflineError {
    #[error("mixer: {0}")]
    Mixer(openlab_audio::ConfigError),
    #[error(transparent)]
    Control(#[from] ControlError),
}

impl OfflineShow {
    /// A show of `ws` on a fresh mixer built from `mixer`, rendered in blocks of
    /// `config.block_frames` (which must not exceed the mixer's `max_block_frames`).
    pub fn new(
        ws: Workspace,
        mixer: MixerConfig,
        config: ControlConfig,
    ) -> Result<Self, OfflineError> {
        Self::with_outbound_capacity(ws, mixer, config, OUTBOUND_CAPACITY)
    }

    /// As [`Self::new`], with an outbound channel of `capacity` messages (tests of a client
    /// that does not keep up).
    pub fn with_outbound_capacity(
        ws: Workspace,
        mixer: MixerConfig,
        config: ControlConfig,
        capacity: usize,
    ) -> Result<Self, OfflineError> {
        Self::build(Some(ws), mixer, config, capacity)
    }

    /// A show with no doc open, as the engine starts ([`Control::empty`]).
    pub fn empty(mixer: MixerConfig, config: ControlConfig) -> Result<Self, OfflineError> {
        Self::build(None, mixer, config, OUTBOUND_CAPACITY)
    }

    fn build(
        ws: Option<Workspace>,
        mixer: MixerConfig,
        config: ControlConfig,
        capacity: usize,
    ) -> Result<Self, OfflineError> {
        let (ctl, mixer_rt) = Mixer::new(mixer).map_err(OfflineError::Mixer)?;
        let channels = mixer_rt.output_channels();
        let block = usize::try_from(config.block_frames.max(1)).unwrap_or(1);
        let (inbox_tx, inbox) = crossbeam_channel::unbounded();
        let (out_tx, outbound) = outbound_channel(capacity);
        let control = match ws {
            Some(ws) => Control::new(ws, ctl, Backend::Offline, config, inbox_tx.clone(), out_tx)?,
            None => Control::empty(ctl, Backend::Offline, config, inbox_tx.clone(), out_tx)?,
        };
        Ok(Self {
            control,
            renderer: OfflineRenderer::new(mixer_rt),
            inbox_tx,
            inbox,
            outbound,
            block,
            channels,
            capture: Vec::new(),
            buf: vec![0.0; block * channels],
            next_id: 0,
            stalls: 0,
            settle_timeout: SETTLE_TIMEOUT,
            wait_pictures: true,
            slow_wait: SLOW_WAIT,
            slow_waits: Vec::new(),
        })
    }

    pub fn control(&self) -> &Control {
        &self.control
    }

    /// Test support: lengthens (or shortens) every later wait for another thread, for tests
    /// whose workers lean on a platform framework that can be slow on a loaded machine.
    #[cfg(feature = "test-support")]
    pub fn set_settle_timeout(&mut self, timeout: Duration) {
        self.settle_timeout = timeout;
    }

    /// Test support: reports waits of `at_least` or longer ([`SLOW_WAIT`] otherwise).
    #[cfg(feature = "test-support")]
    pub fn set_slow_wait(&mut self, at_least: Duration) {
        self.slow_wait = at_least;
    }

    /// The waits reported as slow so far, as written to standard error.
    pub fn slow_waits(&self) -> &[String] {
        &self.slow_waits
    }

    /// Ends the show as the control thread does at shutdown ([`Control::shutdown`]: a hard stop
    /// and the final recovery writes, waited for).
    pub fn shutdown(&mut self) -> FinalWrites {
        self.pump_inbox();
        self.control.shutdown()
    }

    /// The scheduling time a message handled now gets (`rendered + one block`).
    pub fn now(&self) -> SampleTime {
        self.rendered() + self.block as u64
    }

    /// Frames rendered so far.
    pub fn rendered(&self) -> SampleTime {
        self.control.mixer().samples_rendered()
    }

    /// Sends a client message and returns the replies to it.
    pub fn send(&mut self, message: ClientMessage) -> Vec<ServerMessage> {
        let (tx, mut rx) = reply_channel();
        self.pump_inbox();
        let _ = self.control.handle(Inbox::Client { message, reply: tx });
        // A document request is answered by another thread (the file read, the save).
        if self.control.docs_busy() > 0 {
            self.settle_docs();
        }
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// Test support: `messages` arrive together, as at the device loop ([`super::runner`]).
    #[cfg(feature = "test-support")]
    pub fn arrive_together(&mut self, messages: Vec<Inbox>) {
        self.pump_inbox();
        let mut line = super::ahead::Line::default();
        for msg in messages {
            self.control.line_up(&mut line, msg);
        }
        while !line.is_empty() {
            let Some(next) = self.control.take_next(&mut line) else {
                self.control.tick();
                continue;
            };
            if self.control.handle_arrived(next) == super::Flow::Shutdown {
                self.control.shutdown();
                return;
            }
        }
    }

    /// Sends a client message, then waits until `done` holds (answers from other threads
    /// handled, as [`Self::wait_for`]) and returns every reply to it, those sent meanwhile
    /// included.
    #[track_caller]
    pub fn send_until(
        &mut self,
        message: ClientMessage,
        done: impl Fn(&Control) -> bool,
    ) -> Vec<ServerMessage> {
        let (tx, mut rx) = reply_channel();
        self.pump_inbox();
        let _ = self.control.handle(Inbox::Client { message, reply: tx });
        self.wait_for(done);
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// Waits until the document worker and the writer thread have answered everything asked of
    /// them and the answers are applied (ticking, which is where the control loop collects
    /// them). Bounded by the settle timeout, counted in [`Self::stalls`].
    #[track_caller]
    pub fn settle_docs(&mut self) {
        let began = std::time::Instant::now();
        let deadline = began + self.settle_timeout;
        loop {
            self.pump_inbox();
            self.control.tick_through();
            if self.control.docs_busy() == 0 {
                self.note_slow("the document worker", began);
                break;
            }
            if std::time::Instant::now() >= deadline {
                self.stalls += 1;
                self.note_slow("the document worker (gave up)", began);
                break;
            }
            // The answer comes from another thread: wait for it rather than spin.
            if let Ok(msg) = self.inbox.recv_timeout(Duration::from_millis(2)) {
                let _ = self.control.handle(msg);
            }
        }
    }

    /// Test support: `stage`'s monitor windows as the stage host holds them now (every earlier
    /// message to it has been handled first).
    #[cfg(feature = "test-support")]
    #[track_caller]
    pub fn monitor_windows(
        &mut self,
        stage: openlab_core::StageId,
    ) -> Vec<openlab_core::stage_link::MonitorWindow> {
        self.control.probe_monitor_windows(stage);
        self.wait_for(|c| c.monitor_windows(stage).is_some());
        self.control.monitor_windows(stage).unwrap_or_default()
    }

    /// Waits until the stage host has been told every stage and has said where each one is, and
    /// no probe waits (answers handled, ticking). Bounded by the settle timeout, counted in
    /// [`Self::stalls`].
    #[track_caller]
    pub fn settle_stages(&mut self) {
        self.wait_for(|c| c.stages_settled());
    }

    /// Handles inbox messages and ticks until `done` holds. Bounded by the settle timeout,
    /// counted in [`Self::stalls`]; `false` when it gave up.
    #[track_caller]
    pub fn wait_for(&mut self, done: impl Fn(&Control) -> bool) -> bool {
        let began = std::time::Instant::now();
        let deadline = began + self.settle_timeout;
        loop {
            self.pump_inbox();
            self.control.tick_through();
            if done(&self.control) {
                self.note_slow("a condition", began);
                return true;
            }
            if std::time::Instant::now() >= deadline {
                self.stalls += 1;
                self.note_slow("a condition (gave up)", began);
                return false;
            }
            if let Ok(msg) = self.inbox.recv_timeout(Duration::from_millis(2)) {
                let _ = self.control.handle(msg);
            }
        }
    }

    /// Gives a worker thread (a stream being read) one short step to get on, handling whatever
    /// reaches the inbox meanwhile. For a loop that waits on something only a tick's poll can see:
    /// without it the loop can run through its ticks before the thread has run at all.
    pub fn wait_step(&mut self) {
        if let Ok(msg) = self.inbox.recv_timeout(Duration::from_millis(2)) {
            let _ = self.control.handle(msg);
        }
    }

    /// Waits until every host look-up and queued network message has been handled by its worker
    /// and the answers are applied. Bounded by the settle timeout, counted in [`Self::stalls`].
    #[track_caller]
    pub fn settle_net(&mut self) {
        let began = std::time::Instant::now();
        let deadline = began + self.settle_timeout;
        loop {
            self.pump_inbox();
            if self.control.net_busy() == 0 {
                // A worker reports before it counts itself off, so everything is in by now.
                self.pump_inbox();
                self.control.tick_through();
                self.note_slow("the network workers", began);
                break;
            }
            if std::time::Instant::now() >= deadline {
                self.stalls += 1;
                self.note_slow("the network workers (gave up)", began);
                break;
            }
            if let Ok(msg) = self.inbox.recv_timeout(Duration::from_millis(2)) {
                let _ = self.control.handle(msg);
            }
        }
    }

    /// Sends a client message to doc `doc` (as a connection bound to it would) and returns the
    /// replies.
    pub fn send_doc(&mut self, doc: DocId, message: ClientMessage) -> Vec<ServerMessage> {
        let (tx, mut rx) = reply_channel();
        self.pump_inbox();
        let _ = self.control.handle_doc(doc, message, &tx);
        if self.control.docs_busy() > 0 {
            self.settle_docs();
        }
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// A transport action for doc `doc`, with a fresh request id.
    pub fn transport_doc(&mut self, doc: DocId, action: TransportAction) -> Vec<ServerMessage> {
        let id = self.request_id();
        self.send_doc(doc, ClientMessage::Transport { id, action })
    }

    /// Opens another doc ([`Control::open_doc`]) and waits until it is installed (its probes
    /// are not waited for: [`Self::settle_media`]). Its id, or the error it was refused with.
    pub fn open_doc(&mut self, source: DocSource) -> Result<DocId, ErrorBody> {
        let id = self.request_id();
        let (tx, mut rx) = reply_channel();
        self.pump_inbox();
        self.control.open_doc(source, id, &tx);
        if self.control.docs_busy() > 0 {
            self.settle_docs();
        }
        let replies: Vec<ServerMessage> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let opened = self.control.take_opened();
        for reply in replies {
            if let ServerMessage::Result {
                id: rid,
                outcome: Outcome::Error(e),
            } = reply
                && rid == id
            {
                return Err(e);
            }
        }
        opened
            .into_iter()
            .find(|(rid, _)| *rid == id)
            .map(|(_, doc)| doc)
            .ok_or_else(|| ErrorBody::new(ErrorCode::Internal, "no answer"))
    }

    /// Closes doc `doc` ([`Control::close_doc`]) and waits for the autosave removal it asks for.
    pub fn close_doc(&mut self, doc: DocId, discard_changes: bool) -> Result<(), ErrorBody> {
        self.pump_inbox();
        let result = self.control.close_doc(doc, discard_changes);
        if self.control.docs_busy() > 0 {
            self.settle_docs();
        }
        result
    }

    /// App-scope Panic ([`Control::panic_all`]).
    pub fn panic_all(&mut self) {
        let id = self.request_id();
        self.send_app(ClientMessage::Panic { id });
    }

    /// App-scope hotkey down ([`Control::hotkey`]), as the `hotkey` message on an app
    /// connection.
    pub fn hotkey(&mut self, hotkey: &Hotkey) {
        self.hotkey_phase(hotkey, HotkeyPhase::Down);
    }

    /// App-scope hotkey release ([`Control::hotkey_released`]).
    pub fn hotkey_up(&mut self, hotkey: &Hotkey) {
        self.hotkey_phase(hotkey, HotkeyPhase::Up);
    }

    fn hotkey_phase(&mut self, hotkey: &Hotkey, phase: HotkeyPhase) {
        let id = self.request_id();
        self.send_app(ClientMessage::Hotkey {
            id,
            key: hotkey.key.clone(),
            modifiers: hotkey.modifiers,
            phase,
        });
    }

    /// Sends a message as an app connection (one bound to no doc) would, and returns the
    /// replies.
    pub fn send_app(&mut self, message: ClientMessage) -> Vec<ServerMessage> {
        let (tx, mut rx) = reply_channel();
        self.pump_inbox();
        let _ = self.control.handle(Inbox::Conn {
            doc: None,
            message,
            timing: None,
            reply: tx,
        });
        if self.control.docs_busy() > 0 {
            self.settle_docs();
        }
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    /// A transport action with a fresh request id.
    pub fn transport(&mut self, action: TransportAction) -> Vec<ServerMessage> {
        let id = self.request_id();
        self.send(ClientMessage::Transport { id, action })
    }

    pub fn request_id(&mut self) -> RequestId {
        self.next_id += 1;
        RequestId(self.next_id)
    }

    /// Hands the probe workers' answers that have arrived to the control loop.
    /// Handles the next inbox message to arrive within `within` (a report from the stage host,
    /// say) and nothing else: no tick, so the control thread does no routine work, as a hung one
    /// would not. `false` when none came in time.
    #[cfg(feature = "test-support")]
    pub fn handle_next_within(&mut self, within: Duration) -> bool {
        match self.inbox.recv_timeout(within) {
            Ok(msg) => {
                let _ = self.control.handle(msg);
                true
            }
            Err(_) => false,
        }
    }

    /// What messages left waiting is done before the next block, so a render does not depend on how
    /// much one call does.
    fn catch_up(&mut self) {
        if self.control.is_behind() {
            self.control.tick_through();
        }
    }

    fn pump_inbox(&mut self) {
        while let Ok(msg) = self.inbox.try_recv() {
            if self.control.handle(msg) == Flow::Shutdown {
                break;
            }
        }
    }

    /// Waits until every probe, preload and waveform read has answered (or was given up on by
    /// the watchdog) and the answers are in, then ticks. Ticks while it waits, so the probe watchdog runs.
    #[track_caller]
    pub fn settle_media(&mut self) {
        let began = std::time::Instant::now();
        let deadline = began + self.settle_timeout;
        // `probes_pending` scans every probe entry: ask once per batch of answers, not once
        // per answer (a show of thousands of files would make the wait quadratic).
        loop {
            self.pump_inbox();
            if self.control.probes_pending() == 0
                && self.control.preloads_pending() == 0
                && self.control.waveforms_pending() == 0
            {
                break;
            }
            if std::time::Instant::now() >= deadline {
                self.stalls += 1;
                break;
            }
            // As the loop's wakes would.
            self.control.send_probes();
            match self.inbox.recv_timeout(Duration::from_millis(20)) {
                Ok(msg) => {
                    let _ = self.control.handle(msg);
                }
                Err(_) => self.control.tick_through(),
            }
        }
        self.note_slow("probes, preloads and waveforms", began);
        self.pump_inbox();
        self.control.tick_through();
    }

    /// Whether each block first waits for the Video cue starts that wait for their pictures'
    /// opens (on unless a test of a slow or hung open turns it off: the clock then moves on
    /// while the open takes, as it does live).
    pub fn wait_for_pictures(&mut self, on: bool) {
        self.wait_pictures = on;
    }

    /// Renders one block: answers in, streams and picture opens settled, the block rendered
    /// (and captured), then a control tick.
    #[track_caller]
    pub fn step(&mut self) {
        let _ = self.step_timed();
    }

    /// [`Self::step`], returning how long the render alone took (the mixer callback: not the
    /// waits for the disk workers, not the tick). For the render budget gates.
    #[track_caller]
    pub fn step_timed(&mut self) -> Duration {
        self.step_settling(true)
    }

    /// [`Self::step_timed`], waiting for prepared streams too only if `prepared`.
    #[track_caller]
    fn step_settling(&mut self, prepared: bool) -> Duration {
        self.pump_inbox();
        self.catch_up();
        self.settle_chains();
        self.settle_streams(prepared);
        self.settle_pictures();
        let t = std::time::Instant::now();
        self.renderer.render_into(&mut self.buf, &[self.block]);
        let took = t.elapsed();
        self.capture.extend_from_slice(&self.buf);
        self.control.tick_through();
        took
    }

    /// Waits (bounded by the settle timeout, counted in [`Self::stalls`]) for the document
    /// worker's next answer, handling every other message meanwhile, and returns it unhandled,
    /// so a test can time what the control thread does with it ([`Self::deliver`]).
    #[track_caller]
    pub fn next_doc_answer(&mut self) -> Option<Inbox> {
        let began = std::time::Instant::now();
        let deadline = began + self.settle_timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(msg @ Inbox::Doc(_)) => {
                    self.note_slow("the document worker's answer", began);
                    return Some(msg);
                }
                Ok(msg) => {
                    let _ = self.control.handle(msg);
                }
                Err(_) => {
                    self.stalls += 1;
                    self.note_slow("the document worker's answer (gave up)", began);
                    return None;
                }
            }
        }
    }

    /// Waits (bounded by the settle timeout, counted in [`Self::stalls`]) for the next answer of a
    /// copy of media into a show folder, ticking and handling every other message meanwhile, and
    /// returns it unhandled, so a test can time what the control thread does with it
    /// ([`Self::deliver`]).
    #[track_caller]
    pub fn next_copy_answer(&mut self) -> Option<Inbox> {
        let began = std::time::Instant::now();
        let deadline = began + self.settle_timeout;
        loop {
            self.control.tick_through();
            match self.inbox.recv_timeout(Duration::from_millis(2)) {
                Ok(msg @ Inbox::Copy(_)) => return Some(msg),
                Ok(msg) => {
                    let _ = self.control.handle(msg);
                }
                Err(_) if std::time::Instant::now() >= deadline => {
                    self.stalls += 1;
                    self.note_slow("a copy's answer (gave up)", began);
                    return None;
                }
                Err(_) => {}
            }
        }
    }

    /// Renders `frames` (whole blocks) with no control tick in between: a control thread that
    /// is late, so mixer events pile up (tests of the event queue overflowing).
    #[track_caller]
    pub fn render_only(&mut self, frames: u64) {
        let until = self.rendered() + frames;
        while self.rendered() < until {
            self.settle_streams(true);
            self.renderer.render_into(&mut self.buf, &[self.block]);
            self.capture.extend_from_slice(&self.buf);
        }
    }

    /// Renders `frames` (whole blocks, with control ticks) without waiting for the disk: a
    /// stream that has not delivered underruns (tests of a starved voice). Picture opens are
    /// still waited for, as in [`Self::step`].
    #[track_caller]
    pub fn run_unsettled(&mut self, frames: u64) {
        let until = self.rendered() + frames;
        while self.rendered() < until {
            self.pump_inbox();
            self.catch_up();
            self.settle_pictures();
            self.renderer.render_into(&mut self.buf, &[self.block]);
            self.capture.extend_from_slice(&self.buf);
            self.control.tick_through();
        }
    }

    /// As [`Self::run`], but each block waits for the playing streams alone, not for prepared
    /// ones: a held open of a new stream (a test of a slow volume) goes unwaited while the
    /// voices already playing are fed in full.
    #[track_caller]
    pub fn run_holding_prepared(&mut self, frames: u64) {
        let until = self.rendered() + frames;
        while self.rendered() < until {
            let _ = self.step_settling(false);
        }
    }

    /// Renders whole blocks until at least `frames` more have been rendered.
    #[track_caller]
    pub fn run(&mut self, frames: u64) {
        let until = self.rendered() + frames;
        while self.rendered() < until {
            self.step();
        }
    }

    /// Renders until sample `at` has been rendered (whole blocks).
    #[track_caller]
    pub fn run_until(&mut self, at: SampleTime) {
        while self.rendered() <= at {
            self.step();
        }
    }

    /// Waits (bounded, counted in [`Self::stalls`]) until no Video cue's start waits for its
    /// picture's open, unless a test turned that off.
    #[track_caller]
    fn settle_pictures(&mut self) {
        if self.wait_pictures && self.control.pictures_waiting() > 0 {
            self.wait_for(|c| c.pictures_waiting() == 0);
        }
    }

    /// Waits (bounded, counted in [`Self::stalls`]) until every effect chain asked for is built
    /// and handled, so a voice has its effects from its first sample, whatever the machine.
    #[track_caller]
    fn settle_chains(&mut self) {
        let began = std::time::Instant::now();
        while self.control.chains_pending() > 0 {
            let left = self.settle_timeout.saturating_sub(began.elapsed());
            match self.inbox.recv_timeout(left) {
                Ok(msg) => {
                    let _ = self.control.handle(msg);
                }
                Err(_) => {
                    self.stalls += 1;
                    break;
                }
            }
        }
        self.note_slow("the effects", began);
    }

    #[track_caller]
    fn settle_streams(&mut self, prepared: bool) {
        let began = std::time::Instant::now();
        let end = self.rendered() + self.block as u64;
        self.stalls += if prepared {
            self.control.wait_streams(end, self.settle_timeout)
        } else {
            self.control.wait_playing_streams(end, self.settle_timeout)
        };
        self.note_slow("the disk workers", began);
    }

    /// Reports a wait that began at `began` if it took the slow wait ([`SLOW_WAIT`]) or longer:
    /// kept, and written straight to standard error, past the test harness's capture, so it
    /// reaches the log as it happens even in a run that is cut off.
    #[track_caller]
    fn note_slow(&mut self, what: &str, began: std::time::Instant) {
        use std::io::Write;
        let took = began.elapsed();
        if took < self.slow_wait {
            return;
        }
        let caller = std::panic::Location::caller();
        let thread = std::thread::current();
        let line = format!(
            "offline show: waited {:.1} s for {what} at sample {} ({}, {caller})",
            took.as_secs_f64(),
            self.rendered(),
            thread.name().unwrap_or("unnamed thread"),
        );
        let _ = writeln!(std::io::stderr().lock(), "{line}");
        // Kept for a test to read: the first ones are enough.
        if self.slow_waits.len() < MAX_SLOW_WAITS_KEPT {
            self.slow_waits.push(line);
        }
    }

    /// Blocks the driver could not settle in time (a test asserts 0).
    pub fn stalls(&self) -> u64 {
        self.stalls
    }

    /// Everything rendered so far, interleaved.
    pub fn audio(&self) -> &[f32] {
        &self.capture
    }

    /// One output channel of the capture.
    pub fn channel(&self, ch: usize) -> Vec<f32> {
        self.capture
            .iter()
            .skip(ch)
            .step_by(self.channels.max(1))
            .copied()
            .collect()
    }

    /// Messages broadcast since the last call (whichever doc each is about).
    pub fn take_outbound(&mut self) -> Vec<ServerMessage> {
        self.take_outbound_tagged()
            .into_iter()
            .map(|o| o.message)
            .collect()
    }

    /// A baseline for a test that then asserts nothing is said: waits for the input thread's
    /// first survey (told to clients whenever it answers), then drops everything broadcast so far.
    #[cfg(feature = "test-support")]
    #[track_caller]
    pub fn take_outbound_settled(&mut self) -> Vec<ServerMessage> {
        assert!(self.wait_for(|c| c.inputs_settled()), "the input thread");
        self.take_outbound()
    }

    /// Messages broadcast since the last call, with the doc each is about.
    pub fn take_outbound_tagged(&mut self) -> Vec<Outgoing> {
        std::iter::from_fn(|| self.outbound.try_recv().ok())
            .filter_map(Sent::news)
            .collect()
    }

    /// The inbox, for messages from outside (as the network layer would send them).
    pub fn inbox(&self) -> Sender<Inbox> {
        self.inbox_tx.clone()
    }

    /// Hands a message to the control loop as if it came through the inbox.
    pub fn deliver(&mut self, msg: Inbox) -> Flow {
        self.control.handle(msg)
    }

    pub fn tick(&mut self) {
        self.pump_inbox();
        self.control.tick_through();
    }

    /// One media-watch pass (manual mode, `ControlConfig::watch`), its findings handled in a
    /// tick. Whether the pass found anything.
    pub fn watch_pass(&mut self) -> bool {
        let found = match self.watch_pass_batch() {
            Some(batch) => {
                let _ = self.control.handle(Inbox::Watch(WatchAnswer::Batch(batch)));
                true
            }
            None => false,
        };
        self.control.tick_through();
        found
    }

    /// One media-watch pass whose batch is returned instead of handled (a test hands it in
    /// later, e.g. after another workspace was opened).
    pub fn watch_pass_batch(&mut self) -> Option<WatchBatch> {
        self.pump_inbox();
        // Key changes since the last tick go to the watch first.
        self.control.tick_through();
        self.control.watch_pass()
    }

    /// Thread mode: waits (bounded by the settle timeout, counted in [`Self::stalls`]) for the
    /// next message from the watch thread, handling everything else that comes meanwhile,
    /// then ticks. Whether one came.
    pub fn wait_watch(&mut self) -> bool {
        let deadline = std::time::Instant::now() + self.settle_timeout;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(msg @ Inbox::Watch(_)) => {
                    let _ = self.control.handle(msg);
                    self.control.tick_through();
                    return true;
                }
                Ok(msg) => {
                    let _ = self.control.handle(msg);
                }
                Err(_) => {
                    self.stalls += 1;
                    self.control.tick_through();
                    return false;
                }
            }
        }
    }

    pub fn control_mut(&mut self) -> &mut Control {
        &mut self.control
    }

    /// Test support: gives the first doc's cue engine `input` past what refuses it, and carries
    /// out what it says.
    #[cfg(feature = "test-support")]
    pub fn feed_cue_engine(&mut self, input: &openlab_core::Input) {
        self.control.each_doc(|cx| {
            let now = cx.now();
            cx.feed(input.clone(), now);
        });
    }

    pub fn renderer_mut(&mut self) -> &mut OfflineRenderer {
        &mut self.renderer
    }
}
