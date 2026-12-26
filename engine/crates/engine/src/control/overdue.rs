// SPDX-License-Identifier: GPL-3.0-or-later

//! A start whose operator was told that the engine did not answer is not carried out any more: they may
//! have pressed again, and one press would play two cues. The app says with each press until when it waits
//! ([`Timing`]), and that is judged here, as the message has its turn, however long it waited and wherever.
//! What stops, pauses or resets has no such end.
//!
//! What was asked for after such a press and before its operator could know of it goes with it: a GO is for
//! the cue that the playhead move before it was to put there. [`Doc::told_ms`](super::Doc) is that moment.
//!
//! What comes without a [`Timing`] (OSC, MIDI, timecode) is carried out in its turn, whenever that is: its
//! sender was told nothing. A guest's messages have a rule of their own (`guests`).

use std::sync::Arc;

use openlab_core::protocol::{
    ClientMessage, ErrorCode, HotkeyPhase, LogLevel, Timing, TransportAction,
};
use openlab_core::{Hotkey, expires};

use super::{Control, DocCx, DocId, Engine, ReplyTx, fail};

const OVERDUE: &str = "it had its turn after its sender was told that there was no answer";

/// The computer's steady clock ([`openlab_adapters::steady_ms`]), which the app reads too.
#[derive(Clone)]
pub struct SteadyClock(Arc<dyn Fn() -> Option<u64> + Send + Sync>);

impl SteadyClock {
    pub fn system() -> Self {
        Self::new(openlab_adapters::steady_ms)
    }

    pub fn new(now_ms: impl Fn() -> Option<u64> + Send + Sync + 'static) -> Self {
        Self(Arc::new(now_ms))
    }

    /// Test support: the system's, ahead by the milliseconds in `file`, so a test makes the engine late
    /// without waiting.
    #[cfg(feature = "test-support")]
    pub fn ahead_by(file: std::path::PathBuf) -> Self {
        Self::new(move || {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            Some(openlab_adapters::steady_ms()? + text.trim().parse::<u64>().unwrap_or(0))
        })
    }

    fn now_ms(&self) -> Option<u64> {
        (self.0)()
    }
}

impl std::fmt::Debug for SteadyClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SteadyClock")
    }
}

impl Control {
    /// `message` of an app, for `doc` or every doc, if it is still to be carried out. Else it was answered,
    /// and what of it stops something was done.
    pub(super) fn in_time(
        &mut self,
        doc: Option<DocId>,
        message: ClientMessage,
        timing: Option<Timing>,
        to: &ReplyTx,
    ) -> Option<ClientMessage> {
        let Some((timing, now_ms)) = timing.zip(self.eng.config.steady_clock.now_ms()) else {
            return Some(message);
        };
        match message {
            ClientMessage::Transport { id, action } => {
                let in_time = match doc.and_then(|doc| self.cx_of(doc)) {
                    Some(mut cx) => cx.action_in_time(action, timing, now_ms),
                    None => Some(action),
                };
                match in_time {
                    Some(action) => return Some(ClientMessage::Transport { id, action }),
                    None => fail(to, id, ErrorCode::Overdue, OVERDUE),
                }
            }
            ClientMessage::Hotkey {
                id,
                key,
                modifiers,
                phase,
            } => {
                let hotkey = Hotkey { key, modifiers };
                if !self.hotkey_is_overdue(&hotkey, phase, timing, now_ms) {
                    let Hotkey { key, modifiers } = hotkey;
                    return Some(ClientMessage::Hotkey {
                        id,
                        key,
                        modifiers,
                        phase,
                    });
                }
                if phase == HotkeyPhase::Up {
                    self.hotkey_released(&hotkey, |action, ws| !expires(action, ws));
                }
                for doc in self.doc_ids() {
                    if let Some(mut cx) = self.cx_of(doc) {
                        cx.not_done(timing, now_ms);
                        cx.press_lost(None, None);
                    }
                }
                self.eng.tell_overdue();
                fail(to, id, ErrorCode::Overdue, OVERDUE);
            }
            message => return Some(message),
        }
        None
    }

    fn hotkey_is_overdue(
        &self,
        hotkey: &Hotkey,
        phase: HotkeyPhase,
        timing: Timing,
        now_ms: u64,
    ) -> bool {
        let told = self.docs.iter().map(|d| d.told_ms).max();
        if !is_over(timing, now_ms, told.unwrap_or_default()) {
            return false;
        }
        phase == HotkeyPhase::Down
            || self.docs.iter().any(|d| {
                let ws = d.model.ws();
                let lists = ws.lists_with_hotkey(hotkey).into_iter();
                let cues = ws.cues_with_hotkey(hotkey).into_iter();
                lists
                    .map(|list| TransportAction::ListTriggerReleased { list })
                    .chain(cues.map(|cue| TransportAction::TriggerReleased { cue }))
                    .any(|release| expires(&release, ws))
            })
    }
}

/// Whether nobody waits any more for what was sent so: its time is over, or it was sent before `told_ms`.
fn is_over(timing: Timing, now_ms: u64, told_ms: u64) -> bool {
    now_ms >= timing.until_ms || timing.sent_ms < told_ms
}

impl DocCx<'_> {
    /// `action` if it is to be carried out. `None`: it is too late for it, or for some of a batch, whose
    /// stops were carried out.
    fn action_in_time(
        &mut self,
        action: TransportAction,
        timing: Timing,
        now_ms: u64,
    ) -> Option<TransportAction> {
        let ws = self.doc.model.ws();
        if !expires(&action, ws) {
            // It moves the playheads, or unloads the cue, under whoever has pressed something since.
            if now_ms >= timing.until_ms && resets(&action) {
                self.doc.told_ms = self.doc.told_ms.max(now_ms);
            }
            return Some(action);
        }
        if !is_over(timing, now_ms, self.doc.told_ms) {
            return Some(action);
        }
        let stops = match &action {
            TransportAction::Batch { actions } => {
                let mut stops = actions.clone();
                stops.retain(|action| !expires(action, ws));
                stops
            }
            _ => Vec::new(),
        };
        self.not_done(timing, now_ms);
        self.press_lost(None, Some(&action));
        self.eng.tell_overdue();
        if !stops.is_empty() {
            let now = self.now();
            self.transport(TransportAction::Batch { actions: stops }, now);
        }
        None
    }

    /// What was sent so is not carried out: its operator knows by the end of its time, or once they are
    /// answered now.
    fn not_done(&mut self, timing: Timing, now_ms: u64) {
        self.doc.told_ms = self.doc.told_ms.max(timing.until_ms.min(now_ms));
    }
}

fn resets(action: &TransportAction) -> bool {
    match action {
        TransportAction::Reset { .. } | TransportAction::ResetAll => true,
        TransportAction::Batch { actions } => actions.iter().any(resets),
        _ => false,
    }
}

impl Engine {
    fn tell_overdue(&mut self) {
        let now = self.config.clock.now_ms();
        if let Some(count) = self.overdue.hit(now, 1) {
            self.say_overdue(count);
        }
    }

    /// Those not told to the log yet, once it is time.
    pub(super) fn report_overdue(&mut self) {
        if let Some(count) = self.overdue.due(self.config.clock.now_ms()) {
            self.say_overdue(count);
        }
    }

    fn say_overdue(&mut self, count: u64) {
        let text = format!(
            "{count} GOs, starts or playhead moves were not done: the app had said by then that the engine did not answer"
        );
        self.log(LogLevel::Warn, text);
    }
}
