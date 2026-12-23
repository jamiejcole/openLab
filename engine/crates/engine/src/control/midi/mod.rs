// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI on the control thread (TRG-02, CT-31, PB-10): what the MIDI thread reports (device
//! lists, received messages, failed sends) acted on in every open workspace (cue triggers,
//! workspace MIDI controls, MSC, capture, the log), MIDI cues' messages handed to it, and the
//! MIDI overrides.

mod index;
mod io;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(target_os = "macos"))]
mod system;
#[cfg(feature = "test-support")]
mod virtual_midi;

use std::collections::{HashMap, VecDeque};

use crossbeam_channel::Sender;
use openlab_core::protocol::{LogKind, LogLevel, RuntimeChange, ServerMessage, TransportAction};
use openlab_core::{
    CueId, CueKind, CueListId, CueState, Input, MidiEvent, MidiMessageType, MidiOverrides,
    MidiPatchId, MscCommand, MscMessage, OscControlAction, SampleTime, VoiceMessage, parse_midi,
};

use super::fire::Fired;
use super::inbox::Inbox;
use super::{Control, DocCx, DocId, Engine, notice};
use crate::diag::health::Throttle;

pub(super) use index::MidiIndex;
pub use io::{
    MAX_EVENTS_PER_PACKET, MAX_MIDI_DEVICES, MAX_MIDI_UNREAD, MAX_MIDI_WAITING, MAX_SENDS_WAITING,
    MIDI_EVENTS_PER_TURN, MidiIo, MidiNews, Packet,
};
#[cfg(feature = "test-support")]
pub use virtual_midi::VirtualMidi;

/// Which MIDI devices the control loop uses.
#[derive(Clone, Debug, Default)]
pub enum MidiConfig {
    /// None (the offline renderer, tests that do not use MIDI).
    #[default]
    Off,
    /// The machine's.
    System,
    /// Test support: virtual devices the test plugs, plays and reads.
    #[cfg(feature = "test-support")]
    Virtual(VirtualMidi),
}

/// The engine's MIDI: its thread, the devices it last listed, the overrides.
pub(super) struct Midi {
    io: MidiIo,
    inputs: Vec<String>,
    /// `None` until the MIDI thread has listed them: until then no MIDI cue reads broken for a
    /// device it does not see.
    outputs: Option<Vec<String>>,
    pub(super) overrides: MidiOverrides,
    /// Received packets dropped (too many waiting) already reported, and the report's pace.
    dropped_seen: u64,
    /// What received messages ask for, waiting for its turn, and how much was carried out in this
    /// turn of the loop.
    line: VecDeque<Held>,
    acted_on: usize,
    /// Messages refused as too many waited, not yet reported.
    refused: u64,
    drops: Throttle,
    /// The virtual devices a test drives through the protocol (`midi_plug` and the rest).
    #[cfg(feature = "test-support")]
    pub(super) virtual_midi: Option<VirtualMidi>,
}

/// What a received message asks of one workspace.
#[derive(Debug)]
enum Ask {
    Event(Fired),
    Msc(MscMessage, String),
}

/// What waits for its turn, from its place in the order of arrival at its workspace.
#[derive(Debug)]
struct Held {
    doc: DocId,
    place: u64,
    ask: Ask,
}

/// The machine's MIDI, made on the MIDI thread.
fn system_backend() -> Result<Box<dyn io::Backend>, String> {
    #[cfg(target_os = "macos")]
    let backend = mac::MacMidi::new()?;
    #[cfg(not(target_os = "macos"))]
    let backend = system::SystemMidi;
    Ok(Box::new(backend))
}

impl Midi {
    pub(super) fn start(config: &MidiConfig, inbox: Sender<Inbox>) -> Self {
        let io = match config {
            MidiConfig::Off => MidiIo::off(),
            MidiConfig::System => MidiIo::start(system_backend, inbox),
            #[cfg(feature = "test-support")]
            MidiConfig::Virtual(midi) => {
                let backend = midi.clone();
                let io =
                    MidiIo::start(move || Ok(Box::new(backend) as Box<dyn io::Backend>), inbox);
                if let Some(rescanner) = io.rescanner() {
                    midi.attach(rescanner);
                }
                io
            }
        };
        Self {
            io,
            inputs: Vec::new(),
            outputs: None,
            overrides: MidiOverrides::default(),
            dropped_seen: 0,
            line: VecDeque::new(),
            acted_on: 0,
            refused: 0,
            drops: Throttle::default(),
            #[cfg(feature = "test-support")]
            virtual_midi: match config {
                MidiConfig::Virtual(midi) => Some(midi.clone()),
                _ => None,
            },
        }
    }

    /// The output devices listed (none before the first list).
    pub(super) fn outputs(&self) -> &[String] {
        self.outputs.as_deref().unwrap_or_default()
    }

    /// The output devices, once the MIDI thread has listed them.
    pub(super) fn listed_outputs(&self) -> Option<Vec<String>> {
        self.outputs.clone()
    }

    pub(super) fn inputs(&self) -> &[String] {
        &self.inputs
    }

    /// Whether something received waits for its turn.
    pub(super) fn waits(&self) -> bool {
        !self.line.is_empty()
    }

    pub(super) fn in_line(&self) -> usize {
        self.line.len()
    }

    pub(super) fn unread(&self) -> usize {
        self.io.unread()
    }

    /// Sends handed to the MIDI thread and not yet done.
    pub(super) fn busy(&self) -> usize {
        self.io.busy()
    }
}

impl Engine {
    /// The MIDI overrides, for every doc (engine memory only).
    pub(super) fn set_midi_overrides(&mut self, overrides: MidiOverrides) {
        if self.midi.overrides == overrides {
            return;
        }
        self.midi.overrides = overrides;
        let text = if overrides.is_off() {
            "MIDI overrides off: MIDI input and output as set".to_owned()
        } else {
            let names = [
                (overrides.voice_input_disabled, "voice input"),
                (overrides.msc_input_disabled, "MSC input"),
                (overrides.sysex_input_disabled, "SysEx input"),
                (overrides.voice_output_disabled, "voice output"),
                (overrides.msc_output_disabled, "MSC output"),
                (overrides.sysex_output_disabled, "SysEx output"),
            ];
            let off: Vec<&str> = names
                .iter()
                .filter(|(on, _)| *on)
                .map(|(_, n)| *n)
                .collect();
            format!("MIDI {} disabled", off.join(", "))
        };
        self.log_override(text);
    }
}

impl Control {
    /// What the MIDI thread reports.
    pub(super) fn midi_news(&mut self, news: MidiNews) {
        match news {
            MidiNews::Devices { inputs, outputs } => self.midi_devices(inputs, outputs),
            MidiNews::Input(packet) => self.midi_packet(&packet),
            MidiNews::SendFailed {
                doc,
                cue,
                device,
                reason,
            } => {
                if let Some(mut cx) = self.cx_of(doc) {
                    cx.midi_warning(cue, format!("MIDI message to {device} not sent: {reason}"));
                }
            }
            MidiNews::Note { level, message } => self.eng.log(level, message),
        }
    }

    /// New device lists: logged, told to every client, and each doc's MIDI cues marked broken
    /// or not by whether their device is there (F4: a device unplugged mid-show).
    fn midi_devices(&mut self, inputs: Vec<String>, outputs: Vec<String>) {
        let known = self.eng.midi.outputs.is_some();
        let old_inputs = std::mem::replace(&mut self.eng.midi.inputs, inputs.clone());
        let old_outputs = self
            .eng
            .midi
            .outputs
            .replace(outputs.clone())
            .unwrap_or_default();
        if known {
            for (old, new, what) in [
                (&old_inputs, &inputs, "input"),
                (&old_outputs, &outputs, "output"),
            ] {
                for gone in old.iter().filter(|n| !new.contains(n)) {
                    self.eng
                        .log_device(LogLevel::Warn, format!("MIDI {what} \"{gone}\" is gone"));
                }
                for came in new.iter().filter(|n| !old.contains(n)) {
                    self.eng.log_device(
                        LogLevel::Info,
                        format!("MIDI {what} \"{came}\" is connected"),
                    );
                }
            }
        }
        self.eng.out.send(
            None,
            ServerMessage::MidiDevices {
                inputs,
                outputs: outputs.clone(),
            },
        );
        self.each_doc(|cx| {
            let now = cx.now();
            cx.feed(
                Input::MidiOutputs {
                    devices: outputs.clone(),
                },
                now,
            );
        });
        self.eng.outputs.pump();
    }

    /// A received packet, for every open workspace: its stops are carried out now, the rest too
    /// unless this turn of the loop has carried out [`MIDI_EVENTS_PER_TURN`] or more waits already.
    fn midi_packet(&mut self, packet: &Packet) {
        self.eng.midi.io.taken();
        self.eng.midi.refused += packet.skipped as u64;
        for event in &packet.events {
            self.each_doc(|cx| cx.midi_event(&packet.device, event));
        }
        self.eng.outputs.pump();
    }

    /// The tick's turn: a share of what waits, and the count of what was dropped.
    pub(super) fn midi_tick(&mut self) {
        for _ in 0..MIDI_EVENTS_PER_TURN {
            let Some(held) = self.eng.midi.line.pop_front() else {
                break;
            };
            self.eng.waited = Some(held.place);
            if let Some(mut cx) = self.cx_of(held.doc) {
                cx.midi_carry_out(held.ask);
            }
            self.eng.waited = None;
        }
        self.eng.midi.acted_on = 0;
        self.eng.outputs.pump();
        let dropped = self.eng.midi.io.dropped();
        let lost = dropped.saturating_sub(self.eng.midi.dropped_seen);
        self.eng.midi.dropped_seen = dropped;
        let lost = lost + std::mem::take(&mut self.eng.midi.refused);
        let now_ms = self.eng.config.clock.now_ms();
        if let Some(n) = self.eng.midi.drops.hit(now_ms, lost) {
            self.eng.log(
                LogLevel::Warn,
                format!("{n} MIDI message(s) dropped: input arrives faster than the show takes it"),
            );
        }
    }

    /// Whether received MIDI waits, to be read or for its turn.
    pub(super) fn midi_waiting(&self) -> bool {
        self.eng.midi.waits() || self.eng.midi.unread() > 0
    }
}

/// A MIDI cue's message as the log writes it.
fn describe(bytes: &[u8]) -> String {
    let mut events = Vec::new();
    parse_midi(bytes, &mut events, 1);
    match events.first() {
        Some(MidiEvent::Voice(m)) => m.to_string(),
        Some(MidiEvent::Msc(m)) => m.to_string(),
        _ => format!("SysEx {}", hex(bytes)),
    }
}

/// The first 16 of `bytes` in hex, for a log row.
fn hex(bytes: &[u8]) -> String {
    let shown: Vec<String> = bytes.iter().take(16).map(|b| format!("{b:02X}")).collect();
    let more = if bytes.len() > 16 { " ..." } else { "" };
    format!("{}{more}", shown.join(" "))
}

impl DocCx<'_> {
    /// The list GO and the playhead controls act on: the one whose playhead moved last, else
    /// the main list (the first that is not a cart; a cart has no playhead).
    pub(super) fn active_list(&self) -> Option<CueListId> {
        let ws = self.doc.model.ws();
        self.doc
            .active_list
            .filter(|id| ws.has_playhead(*id))
            .or_else(|| ws.main_list())
    }

    /// One received message, for this workspace.
    fn midi_event(&mut self, device: &str, event: &MidiEvent) {
        let overrides = self.eng.midi.overrides;
        let settings = &self.doc.model.ws().settings;
        let controls = settings.midi_controls.clone();
        let logging = settings.log_midi_in;
        let source = format!("midi {device}");
        let note = |off: bool, what: &str| {
            if off {
                format!(" (MIDI {what} input is disabled)")
            } else {
                String::new()
            }
        };
        match event {
            MidiEvent::Voice(message) => {
                let off = overrides.voice_input_disabled;
                if logging {
                    let text = format!("{message}{}", note(off, "voice"));
                    self.eng.observe_midi(LogKind::MidiIn, source.clone(), text);
                }
                if !off {
                    self.midi_voice(message, &controls, source);
                }
            }
            MidiEvent::Msc(message) => {
                let off = overrides.msc_input_disabled;
                if logging {
                    let text = format!("{message}{}", note(off, "MSC"));
                    self.eng.observe_midi(LogKind::MidiIn, source.clone(), text);
                }
                if !off && controls.hears_msc(message) {
                    self.eng
                        .observe_trigger(source.clone(), message.to_string());
                    self.midi_ask(Ask::Msc(message.clone(), source));
                }
            }
            MidiEvent::Quarter(data) => self.timecode_quarter(device, *data),
            MidiEvent::SysEx {
                malformed_msc,
                bytes,
            } => {
                self.timecode_sysex(device, bytes);
                let ours = malformed_msc.is_some_and(|id| controls.answers_msc_device(id));
                if ours && !overrides.msc_input_disabled {
                    let text = format!("a malformed MSC message was ignored: {}", hex(bytes));
                    self.msc_warning(text, &source);
                } else if logging {
                    let off = note(overrides.sysex_input_disabled, "SysEx");
                    let text = format!("SysEx {}{off}", hex(bytes));
                    self.eng.observe_midi(LogKind::MidiIn, source, text);
                }
            }
        }
    }

    /// A voice message: a capture wait takes it; otherwise the workspace's MIDI controls and
    /// every cue and list whose MIDI trigger it matches act on it.
    fn midi_voice(
        &mut self,
        message: &VoiceMessage,
        controls: &openlab_core::MidiControls,
        source: String,
    ) {
        // Any channel: a cue's trigger keeps the channel captured, and the controls page says
        // when the message is not on the channel the workspace listens on.
        if self.doc.midi_capture.is_some() {
            self.doc.midi_capture = None;
            self.document();
            self.eng.out.send(
                Some(self.doc.id),
                ServerMessage::MidiCaptured { message: *message },
            );
            return;
        }
        let actions = controls.actions_for(message);
        let mut event = (self.doc.midi_index).fired_by(&self.doc.model, message, controls);
        event.controls = actions;
        if event.is_empty() {
            return;
        }
        self.eng.observe_trigger(source, message.to_string());
        self.midi_ask(Ask::Event(event));
    }

    /// Carries out what a message asks for, or puts it in line with its stops made first.
    fn midi_ask(&mut self, ask: Ask) {
        let midi = &mut self.eng.midi;
        if midi.line.is_empty() && midi.acted_on < MIDI_EVENTS_PER_TURN {
            midi.acted_on += 1;
            return self.midi_carry_out(ask);
        }
        let rest = match ask {
            Ask::Event(event) => {
                let (stops, rest) = self.stops_first(event);
                if !stops.is_empty() {
                    self.midi_carry_out(Ask::Event(stops));
                }
                (!rest.is_empty()).then_some(Ask::Event(rest))
            }
            Ask::Msc(message, source) => {
                if self.msc_stops(&message) {
                    return self.msc(&message, &source);
                }
                Some(Ask::Msc(message, source))
            }
        };
        let Some(ask) = rest else { return };
        if self.eng.midi.line.len() >= MAX_MIDI_WAITING {
            self.eng.midi.refused += 1;
            return;
        }
        let (doc, place) = (self.doc.id, self.doc.model.waits());
        self.eng.midi.line.push_back(Held { doc, place, ask });
    }

    fn midi_carry_out(&mut self, ask: Ask) {
        match ask {
            Ask::Event(event) => {
                let now = self.now();
                self.fire(event, now);
            }
            Ask::Msc(message, source) => self.msc(&message, &source),
        }
    }

    /// The stops among what `event` fires, and the rest. A list on the same message as a control
    /// is told of here, as the two may come apart.
    fn stops_first(&mut self, mut event: Fired) -> (Fired, Fired) {
        if !event.controls.is_empty() {
            for list in std::mem::take(&mut event.lists) {
                self.trigger_clash(list);
            }
        }
        let start = |cue| TransportAction::Start {
            cue,
            audition: false,
        };
        let release = |cue| TransportAction::TriggerReleased { cue };
        let release_list = |list| TransportAction::ListTriggerReleased { list };
        let control = |control: &OscControlAction| {
            (self.control_transport(*control)).is_some_and(|action| self.is_stop(&action))
        };
        let (controls, other_controls) = event.controls.into_iter().partition(control);
        let (cues, other_cues) = (event.cues.into_iter()).partition(|c| self.is_stop(&start(*c)));
        let (released, other_released) =
            (event.released.into_iter()).partition(|c| self.is_stop(&release(*c)));
        let (released_lists, other_released_lists) =
            (event.released_lists.into_iter()).partition(|l| self.is_stop(&release_list(*l)));
        let stops = Fired {
            controls,
            lists: Vec::new(),
            cues,
            released_lists,
            released,
        };
        let rest = Fired {
            controls: other_controls,
            lists: event.lists,
            cues: other_cues,
            released_lists: other_released_lists,
            released: other_released,
        };
        (stops, rest)
    }

    /// A workspace control action, as its OSC message or key does it: "selected" is the active
    /// list's playhead cue.
    pub(super) fn midi_control(&mut self, action: OscControlAction, now: SampleTime) {
        if let Some(transport) = self.control_transport(action) {
            if let Some(why) = self.audition_refusal(&transport) {
                return self.msc_warning(format!("{}: {why}", action.words()), "midi");
            }
            self.transport(transport, now);
        }
    }

    fn control_transport(&self, action: OscControlAction) -> Option<TransportAction> {
        let list = self.active_list();
        let engine = self.doc.model.engine();
        let playhead = list.and_then(|l| engine.playhead(l));
        match action {
            OscControlAction::Go => list.map(|list| TransportAction::Go {
                list,
                audition: false,
            }),
            OscControlAction::PreviewSelected => playhead.map(|cue| TransportAction::Preview {
                cue,
                audition: false,
            }),
            OscControlAction::LoadSelected => {
                playhead.map(|cue| TransportAction::Load { cue, at: 0.0 })
            }
            OscControlAction::PanicSelected => {
                playhead.map(|cue| TransportAction::PanicCue { cue })
            }
            OscControlAction::PauseResumeSelected => {
                playhead.and_then(|cue| match engine.shown_state(cue) {
                    CueState::Paused | CueState::Broken => Some(TransportAction::Resume { cue }),
                    s if s.is_active() => Some(TransportAction::Pause { cue }),
                    _ => None,
                })
            }
            OscControlAction::PlayheadPrevious => {
                list.map(|list| TransportAction::PlayheadPrevious { list })
            }
            OscControlAction::PlayheadNext => {
                list.map(|list| TransportAction::PlayheadNext { list })
            }
            OscControlAction::PlayheadPreviousSequence => {
                list.map(|list| TransportAction::PlayheadPreviousSequence { list })
            }
            OscControlAction::PlayheadNextSequence => {
                list.map(|list| TransportAction::PlayheadNextSequence { list })
            }
            OscControlAction::PanicAll => Some(TransportAction::Panic),
            OscControlAction::PauseAll => Some(TransportAction::PauseAll),
            OscControlAction::ResumeAll => Some(TransportAction::ResumeAll),
            OscControlAction::ResetAll => Some(TransportAction::ResetAll),
            OscControlAction::AuditionGo => list.map(|list| TransportAction::Go {
                list,
                audition: true,
            }),
            OscControlAction::AuditionPreview => playhead.map(|cue| TransportAction::Preview {
                cue,
                audition: true,
            }),
        }
    }

    /// Whether an MSC command is a stop, or the start of a cue that is there to make one.
    fn msc_stops(&mut self, message: &MscMessage) -> bool {
        match (message.command, message.number.as_deref()) {
            (MscCommand::Stop | MscCommand::AllOff | MscCommand::Reset, _) => true,
            (MscCommand::Go, Some(number)) => {
                let cue = (self.doc.midi_index).numbered(&self.doc.model, number, None);
                let cue = cue.and_then(|cue| self.doc.model.ws().find_cue(cue));
                cue.is_some_and(|cue| cue.kind.stops_target())
            }
            _ => false,
        }
    }

    /// An MSC command for this workspace (QLab 5 manual p. 103's table). A cue number or list
    /// that names nothing does nothing but a warning row: an MSC GO for the wrong cue in a live
    /// show is worse than none.
    fn msc(&mut self, message: &MscMessage, source: &str) {
        let ws = self.doc.model.ws();
        let list = match message.list.as_deref() {
            Some(number) => {
                match ws
                    .cue_lists
                    .iter()
                    .find(|l| l.number.as_deref() == Some(number))
                {
                    Some(l) => Some(l.id),
                    None => {
                        let text = format!("{message}: no cue list is numbered \"{number}\"");
                        return self.msc_warning(text, source);
                    }
                }
            }
            None => self.active_list(),
        };
        let cue = match message.number.as_deref() {
            Some(number) => {
                let within = message.list.as_ref().and(list);
                let found = (self.doc.midi_index).numbered(&self.doc.model, number, within);
                match found {
                    Some(cue) => Some(cue),
                    None => {
                        let text = format!("{message}: no cue is numbered \"{number}\"");
                        return self.msc_warning(text, source);
                    }
                }
            }
            None => None,
        };
        let playhead = list.and_then(|l| self.doc.model.engine().playhead(l));
        let transport = match (message.command, cue) {
            (MscCommand::Go, None) => list.map(|list| TransportAction::Go {
                list,
                audition: false,
            }),
            (MscCommand::Go, Some(cue)) => Some(TransportAction::Start {
                cue,
                audition: false,
            }),
            (MscCommand::Stop, None) => Some(TransportAction::PauseAll),
            (MscCommand::Stop, Some(cue)) => Some(TransportAction::Pause { cue }),
            (MscCommand::Resume, None) => Some(TransportAction::ResumeAll),
            (MscCommand::Resume, Some(cue)) => Some(TransportAction::Resume { cue }),
            (MscCommand::Load, cue) => cue
                .or(playhead)
                .map(|cue| TransportAction::Load { cue, at: 0.0 }),
            (MscCommand::AllOff, _) => Some(TransportAction::Panic),
            (MscCommand::Reset, None) => Some(TransportAction::ResetAll),
            (MscCommand::Reset, Some(cue)) => Some(TransportAction::Reset { cue }),
            (MscCommand::StandbyPlus, _) => list.map(|list| TransportAction::PlayheadNext { list }),
            (MscCommand::StandbyMinus, _) => {
                list.map(|list| TransportAction::PlayheadPrevious { list })
            }
            (MscCommand::SequencePlus, _) => {
                list.map(|list| TransportAction::PlayheadNextSequence { list })
            }
            (MscCommand::SequenceMinus, _) => {
                list.map(|list| TransportAction::PlayheadPreviousSequence { list })
            }
        };
        if let Some(transport) = transport {
            let now = self.now();
            self.transport(transport, now);
        }
    }

    /// Limited as the device's `midi_in` records are: a console can send these as fast as it
    /// likes.
    fn msc_warning(&mut self, text: String, source: &str) {
        self.observe_midi_warning(source.to_owned(), text);
    }

    /// A MIDI cue's turn (CT-31): its bytes handed to the MIDI thread for its patch's device,
    /// unless that kind of MIDI output is disabled. Whatever goes wrong is a warning; the cue
    /// completes regardless (as a Network cue does).
    pub(super) fn send_midi(&mut self, cue: CueId, patch: MidiPatchId, bytes: Vec<u8>) {
        let ws = self.doc.model.ws();
        let kind = match ws.find_cue(cue).map(|c| &c.kind) {
            Some(CueKind::Midi { message, .. }) => message.message_type,
            _ => MidiMessageType::Voice,
        };
        let Some(patch) = ws.midi_patches.iter().find(|p| p.id == patch).cloned() else {
            // Cannot happen: a cue without its patch has a problem and does not send.
            return self.midi_warning(cue, "MIDI patch missing".to_owned());
        };
        let logging = ws.settings.log_midi_out;
        if self.eng.midi.overrides.output_disabled(kind) {
            if logging {
                let text = format!(
                    "{} to {} not sent: MIDI output of this kind is disabled",
                    describe(&bytes),
                    patch.name
                );
                self.eng
                    .observe_midi(LogKind::MidiOut, format!("midi: {}", patch.name), text);
            }
            return;
        }
        let Some(device) = patch.device.as_deref() else {
            return self.midi_warning(cue, format!("MIDI patch {} has no device", patch.name));
        };
        let text = logging.then(|| format!("{} to {}", describe(&bytes), patch.name));
        match self.eng.midi.io.send(self.doc.id, cue, device, bytes) {
            Ok(()) => {
                if let Some(text) = text {
                    self.eng
                        .observe_midi(LogKind::MidiOut, format!("midi: {}", patch.name), text);
                }
            }
            Err(why) => self.midi_warning(
                cue,
                format!("MIDI message to {} not sent: {why}", patch.name),
            ),
        }
    }

    /// A show-time notice (`midi_send_failed`) for a MIDI cue, logged and sent to clients; a
    /// fading cue's are told at most once in a while, with the count since.
    fn midi_warning(&mut self, cue: CueId, message: String) {
        let now_ms = self.eng.config.clock.now_ms();
        let Some(n) = self.doc.midi_reports.entry(cue).or_default().hit(now_ms, 1) else {
            return;
        };
        let message = if n > 1 {
            format!("{message} ({} more since the last report)", n - 1)
        } else {
            message
        };
        let changes = vec![RuntimeChange::Warning {
            warning: notice("midi_send_failed", message, Some(cue)),
        }];
        self.observe_changes(&changes);
        self.runtime(changes);
        self.doc
            .midi_reports
            .retain(|_, throttle| !throttle.idle(now_ms));
    }
}

/// MIDI warnings told per cue, paced.
pub(super) type MidiReports = HashMap<CueId, Throttle>;

/// The MIDI patches a new workspace starts with: one per output device listed, named after it
/// (QLab 5 manual p. 114).
pub(super) fn default_patches(outputs: &[String]) -> Vec<openlab_core::MidiPatch> {
    outputs
        .iter()
        .take(openlab_core::MAX_MIDI_PATCHES)
        .filter(|name| openlab_core::midi_device_problem(name).is_none())
        .map(|name| openlab_core::MidiPatch {
            id: openlab_core::MidiPatchId(super::docs::random_id()),
            name: name.clone(),
            device: Some(name.clone()),
        })
        .collect()
}
