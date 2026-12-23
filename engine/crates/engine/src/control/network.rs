// SPDX-License-Identifier: GPL-3.0-or-later

//! A doc's network output: a Network cue's OSC message handed to [`netout::NetOut`], its
//! answers and reports, and the operator's switch that disables all network output.

use std::sync::atomic::Ordering;

use openlab_core::protocol::{LogKind, LogLevel, RuntimeChange};
use openlab_core::{CueId, CueKind, NetworkFadeType, NetworkPatchId, OscArg};

use crate::osc::log_text_of;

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

impl Engine {
    /// PB-10, for every doc.
    pub(super) fn set_network_disabled(&mut self, disabled: bool) {
        if self.network_disabled() != disabled {
            self.net_disabled.store(disabled, Ordering::SeqCst);
            let text = if disabled {
                "network output disabled: Network cues send nothing"
            } else {
                "network output enabled"
            };
            self.log(LogLevel::Warn, text.to_owned());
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
            self.log(LogLevel::Warn, text.to_owned());
        }
    }
}

impl DocCx<'_> {
    /// A Network cue's turn (CT-30): encodes the message and hands it to its destination's
    /// worker. Whatever goes wrong is a warning; the cue completes regardless (QLab: a Network
    /// cue does not wait for, or learn of, delivery).
    pub(super) fn send_osc(
        &mut self,
        cue: CueId,
        destination: NetworkPatchId,
        address: &str,
        args: &[OscArg],
    ) {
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
            self.net_warning(cue, "network patch missing".to_owned());
            return;
        };
        if self.doc.net.disabled() {
            let Some(more) = self.reportable(cue) else {
                return;
            };
            let label = self.cue_label(cue);
            self.record(
                LogKind::Engine,
                LogLevel::Info,
                format!(
                    "{label}: network output is disabled, {address} to {} not sent{}",
                    patch.name,
                    more_text(more)
                ),
                Some(cue),
                None,
            );
            return;
        }
        let packet = match netout::packet(address, args, patch.protocol) {
            Ok(p) => p,
            Err(e) => return self.net_warning(cue, format!("message not sent: {e}")),
        };
        match self.doc.net.send(&patch, cue, packet) {
            // Only while the workspace's OSC output log is on (QLab's Logs tab tick); off, not
            // even the text is built.
            SendOutcome::Queued if self.doc.model.ws().settings.log_osc_out => {
                // Address and arguments as the cue holds them, so the log shows what the desk
                // was sent; a failed delivery is its own warning later.
                let text = log_text_of(address, args.iter().map(osc_arg_text));
                self.eng.observe_osc(
                    LogKind::OscOut,
                    format!("network: {}", patch.name),
                    format!("{text} to {}", patch.name),
                );
            }
            SendOutcome::Queued | SendOutcome::Suppressed => {}
            SendOutcome::Refused(why) => {
                self.net_warning(cue, format!("message to {} not sent: {why}", patch.name));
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
                ..
            } => {
                let message = format!("message to {destination} not sent: {reason}");
                // A TCP failure also asks for a fresh look-up of the host.
                self.doc.net.answer(answer, now);
                self.net_warning(cue, message);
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
    fn reportable(&mut self, cue: CueId) -> Option<u32> {
        let repeats =
            self.doc.model.ws().find_cue(cue).is_some_and(
                |c| matches!(&c.kind, CueKind::Network { send, .. } if send.is_timed() || send.fade_type == NetworkFadeType::Fade2d),
            );
        if !repeats {
            return Some(0);
        }
        let now = self.now();
        self.doc.net.report(cue, now)
    }

    /// A show-time notice (`network_send_failed`) for a Network cue, logged and sent to clients.
    fn net_warning(&mut self, cue: CueId, message: String) {
        let Some(more) = self.reportable(cue) else {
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
