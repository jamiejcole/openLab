// SPDX-License-Identifier: GPL-3.0-or-later

//! A doc's network output: a Network cue's message handed to [`netout::NetOut`], its
//! answers and reports, and the operator's switch that disables all network output.

use std::sync::atomic::Ordering;

use openlab_core::protocol::{LogKind, LogLevel, NetworkOutputOverrides, RuntimeChange};
use openlab_core::{
    CueId, CueKind, NetworkFadeType, NetworkMessage, NetworkMessageType, NetworkPatchId, OscArg,
};

use crate::osc::{MAX_LOG_TEXT_CHARS, log_text_of};

use super::netout::{self, NetAnswer, SendOutcome};
use super::{DocCx, Engine, notice};

/// An argument of a Network cue's message as a log line writes it (as received ones are).
fn osc_arg_text(arg: &OscArg) -> String {
    match arg {
        OscArg::Int { value } => value.to_string(),
        OscArg::Float { value } => value.to_string(),
        OscArg::String { value } => format!("{:?}", value.chars().take(240).collect::<String>()),
        OscArg::Bool { value } => value.to_string(),
    }
}

/// A message as a log line writes it: an address and its arguments, a text with its control
/// characters escaped, or hex pairs; cut to a length.
fn message_text(message: &NetworkMessage) -> String {
    match message {
        NetworkMessage::Osc { address, args } => {
            log_text_of(address, args.iter().map(osc_arg_text))
        }
        NetworkMessage::Bytes { bytes, hex } => {
            // No more than a line shows, and one so that it says there is more.
            let shown = bytes.iter().take(MAX_LOG_TEXT_CHARS + 1);
            let text = if *hex {
                let pairs: Vec<String> = shown.map(|b| format!("{b:02X}")).collect();
                pairs.join(" ")
            } else {
                shown.map(|b| char::from(*b)).collect()
            };
            log_text_of(&text, [])
        }
    }
}

/// Where network messages come from or go to, in the log.
const DEVICES: &str = "other devices";
const THIS_COMPUTER: &str = "this computer";

/// What the patches held back were worked out from: the switches, this computer's addresses and
/// those of the doc's destinations, by the number of their last change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct HeldBackBy {
    off: NetworkOutputOverrides,
    own: u64,
    destinations: u64,
}

impl super::Control {
    /// The network input overrides, for every doc: OSC from other devices, and from this computer.
    pub(super) fn set_network_input_disabled(&mut self, external: bool, local: bool) {
        let eng = &mut self.eng;
        let mut said = Vec::new();
        for (off, now, whose) in [
            (external, &mut eng.network_external_input_disabled, DEVICES),
            (local, &mut eng.network_local_input_disabled, THIS_COMPUTER),
        ] {
            if *now == off {
                continue;
            }
            *now = off;
            let text = if off {
                format!("network input from {whose} disabled: OSC from there is held back")
            } else {
                format!("network input from {whose} enabled")
            };
            said.push(text);
        }
        if said.is_empty() {
            return;
        }
        for text in said {
            self.eng.log_override(text);
        }
        // Every workspace's list says it while it is so.
        for doc in &mut self.docs {
            doc.warnings_dirty = true;
        }
    }
}

impl Engine {
    /// PB-10, for every doc.
    pub(super) fn set_network_output(&mut self, off: NetworkOutputOverrides) {
        let was = self.network_output();
        if was == off {
            return;
        }
        self.net_switches.set(off);
        for (was, off, whose) in [
            (was.external_disabled, off.external_disabled, DEVICES),
            (was.local_disabled, off.local_disabled, THIS_COMPUTER),
        ] {
            if was != off {
                self.log_override(if off {
                    format!("network output to {whose} disabled: nothing is sent there")
                } else {
                    format!("network output to {whose} enabled")
                });
            }
        }
    }
}

impl Engine {
    /// The Timecode output override, for every doc: the voices follow at the next tick.
    pub(super) fn set_timecode_disabled(&mut self, disabled: bool) {
        if self.timecode_disabled() != disabled {
            self.timecode_disabled.store(disabled, Ordering::SeqCst);
            let text = if disabled {
                "timecode output disabled: Timecode cues send no timecode"
            } else {
                "timecode output enabled"
            };
            self.log_override(text.to_owned());
        }
    }
}

impl DocCx<'_> {
    /// Keeps the list of patches whose cues send nothing, and tells it when it changed. With all
    /// output on it looks at one number.
    pub(super) fn follow_held_back(&mut self) {
        let off = self.eng.network_output();
        let on = off == NetworkOutputOverrides::default();
        if on && self.doc.held_back_by.off == off {
            return;
        }
        if !on {
            (self.eng.own).follow_unless_busy(&self.eng.own_addresses);
        }
        let by = HeldBackBy {
            off,
            own: self.eng.own.seen(),
            destinations: self.doc.net.changes(),
        };
        if by == self.doc.held_back_by {
            return;
        }
        self.doc.held_back_by = by;
        let held: Vec<NetworkPatchId> = (self.doc.model.ws().network_patches.iter())
            .filter(|p| !on && self.doc.net.held_back(p, off, &self.eng.own))
            .map(|p| p.id)
            .collect();
        if held != self.doc.network_held_back {
            self.doc.network_held_back = held;
            self.document();
        }
    }

    /// A Network cue's turn (CT-30): encodes the message and hands it to its destination's
    /// worker. Whatever goes wrong is a warning; the cue completes regardless (QLab: a Network
    /// cue does not wait for, or learn of, delivery).
    pub(super) fn send_network(
        &mut self,
        cue: CueId,
        destination: NetworkPatchId,
        message: &NetworkMessage,
    ) {
        let raw = matches!(message, NetworkMessage::Bytes { .. });
        let Some(patch) = self
            .doc
            .model
            .ws()
            .network_patches
            .iter()
            .find(|p| p.id == destination)
            .cloned()
        else {
            // Cannot happen: a cue without its patch has a problem and does not send.
            self.net_warning(cue, raw, "network patch missing".to_owned());
            return;
        };
        if self.doc.net.disabled() {
            let Some(more) = self.reportable(cue, raw) else {
                return;
            };
            let label = self.cue_label(cue);
            let text = match message {
                NetworkMessage::Osc { address, .. } => address.clone(),
                NetworkMessage::Bytes { .. } => message_text(message),
            };
            self.record(
                LogKind::Engine,
                LogLevel::Info,
                format!(
                    "{label}: network output is disabled, {text} to {} not sent{}",
                    patch.name,
                    more_text(more)
                ),
                Some(cue),
                None,
            );
            return;
        }
        // Known already to go nowhere: its worker says so, and the log does not list it as sent.
        let off = self.eng.network_output();
        let held = off != NetworkOutputOverrides::default()
            && self.doc.net.held_back(&patch, off, &self.eng.own);
        let sent = match message {
            NetworkMessage::Osc { address, args } => {
                match netout::packet(address, args, patch.protocol) {
                    Ok(packet) => self.doc.net.send(&patch, cue, packet),
                    Err(e) => {
                        return self.net_warning(cue, raw, format!("message not sent: {e}"));
                    }
                }
            }
            NetworkMessage::Bytes { bytes, .. } => {
                self.doc.net.send_raw(&patch, cue, bytes.clone())
            }
        };
        match sent {
            // Only while the workspace's OSC output log is on (QLab's Logs tab tick); off, not
            // even the text is built.
            SendOutcome::Queued if self.doc.model.ws().settings.log_osc_out && !held => {
                // The message as it was handed over, so the log shows what the device was sent;
                // a failed delivery is its own warning later.
                let text = message_text(message);
                self.eng.observe_osc(
                    LogKind::OscOut,
                    format!("network: {}", patch.name),
                    format!("{text} to {}", patch.name),
                );
            }
            SendOutcome::Queued | SendOutcome::Suppressed => {}
            SendOutcome::Refused(why) => {
                self.net_warning(
                    cue,
                    raw,
                    format!("message to {} not sent: {why}", patch.name),
                );
            }
        }
    }

    /// A worker's answer: a failed send is a warning; a look-up goes to the cue engine.
    pub(super) fn net_answer(&mut self, answer: NetAnswer) {
        let now = self.now();
        match answer {
            NetAnswer::SendFailed {
                cue,
                ref destination,
                ref reason,
                raw,
                ..
            } => {
                let message = format!("message to {destination} not sent: {reason}");
                // A TCP failure also asks for a fresh look-up of the host.
                self.doc.net.answer(answer, now);
                self.net_warning(cue, raw, message);
            }
            NetAnswer::HeldBack {
                cue,
                destination,
                local,
                raw,
            } => {
                if let Some(more) = self.reportable(cue, raw) {
                    let label = self.cue_label(cue);
                    let whose = if local { THIS_COMPUTER } else { DEVICES };
                    self.record(
                        LogKind::Engine,
                        LogLevel::Info,
                        format!(
                            "{label}: network output to {whose} is disabled, message to \
                             {destination} not sent{}",
                            more_text(more)
                        ),
                        Some(cue),
                        None,
                    );
                }
            }
            lookup @ NetAnswer::Lookup { .. } => {
                self.doc.net.answer(lookup, now);
            }
        }
        self.note_lookup_limit();
    }

    pub(super) fn note_lookup_limit(&mut self) {
        for note in self.doc.net.take_notes() {
            self.log(LogLevel::Warn, note);
        }
        if self.doc.net.take_limit_note() {
            self.log(
                LogLevel::Warn,
                "host look-ups are stuck; sends to names waiting for one resolve the name themselves"
                    .to_owned(),
            );
        }
    }

    /// `Some(n)` when a send problem of `cue` is to be reported now, `n` of its problems having
    /// gone unreported before it. A Network cue that resends or fades sends up to 120 messages
    /// a second, as does the live preview of a 2D fade whatever its duration, so its problems are
    /// reported at most once a second; a cue that sends once has every one reported.
    /// So does one that sends text or hex (`raw`).
    fn reportable(&mut self, cue: CueId, raw: bool) -> Option<u32> {
        let repeats = !raw
            && self.doc.cue(cue).is_some_and(
                |c| matches!(&c.kind, CueKind::Network { send, .. } if send.is_timed(NetworkMessageType::Osc) || send.fade_type == NetworkFadeType::Fade2d),
            );
        if !repeats {
            return Some(0);
        }
        let now = self.now();
        self.doc.net.report(cue, now)
    }

    /// A show-time notice (`network_send_failed`) for a Network cue, logged and sent to clients.
    fn net_warning(&mut self, cue: CueId, raw: bool, message: String) {
        let Some(more) = self.reportable(cue, raw) else {
            return;
        };
        let message = format!("{message}{}", more_text(more));
        let changes = vec![RuntimeChange::Warning {
            warning: notice("network_send_failed", message, Some(cue)),
        }];
        self.observe_changes(&changes);
        self.runtime(changes);
    }
}

/// What a report adds for the ones before it that were not reported.
fn more_text(more: u32) -> String {
    if more == 0 {
        String::new()
    } else {
        format!(" ({more} more since the last report)")
    }
}
