// SPDX-License-Identifier: GPL-3.0-or-later

//! Transport actions (GO, stop, pause, panic, hotkeys): what each feeds the cue engine, and the
//! orphaned voices a stop or panic must silence itself.

use openlab_audio::CommandKind;
use openlab_core::protocol::{ClientMessage, TransportAction};
use openlab_core::{CueId, CueState, Input, SampleTime, descendants};

use super::{Control, DocCx, DocId, Inbox, voices};

impl DocCx<'_> {
    /// A transport action on this doc (from its client, or an app-scope panic or hotkey).
    pub(super) fn transport(&mut self, action: TransportAction, now: SampleTime) {
        // Every item at this one `now`, in order, before anything else is handled: cues started
        // together start on the same sample (NFR-21). The codec refused any item `batch_cue`
        // does not accept (a nested batch among them); a batch from elsewhere is held to it too.
        if let TransportAction::Batch { actions } = action {
            // The panic_cue items after the first are one press with it: a child an earlier
            // item's group set fading is not pressed a second time (PB-03).
            let mut panicked = false;
            for item in actions {
                if item.batch_cue().is_some() {
                    let panic_cue = matches!(item, TransportAction::PanicCue { .. });
                    self.transport_one(item, now, panicked);
                    panicked |= panic_cue;
                }
            }
            return;
        }
        self.transport_one(action, now, false);
    }

    /// One transport action; `later_panic`: a `panic_cue` after another of the same batch.
    fn transport_one(&mut self, action: TransportAction, now: SampleTime, later_panic: bool) {
        // A seek names a time in the cue's file; the cue engine counts a Video cue's into its
        // action, where its plan (trims, slices, loops) first stands there.
        let action = match action {
            TransportAction::Seek { cue, position } if self.is_video(cue) => {
                match self.video_seek_point(cue, position) {
                    Some(position) => TransportAction::Seek { cue, position },
                    // A still, or a movie not probed: no point to go to.
                    None => return,
                }
            }
            action => action,
        };
        let scope = orphan_scope(&action);
        let panic = matches!(action, TransportAction::Panic);
        self.observe_transport(&action);
        if let Some(input) = transport_input(action) {
            let input = match input {
                Input::PanicCue { cue } if later_panic => Input::PanicCueInBatch { cue },
                input => input,
            };
            self.feed(input, now);
        }
        // While no device plays a panic fade could only play once one is back, so it stops
        // everything at once: a second Panic within the fade is a hard stop (unless this one
        // already was).
        if panic && self.eng.outputs.is_frozen() && self.doc.model.engine().panic_end().is_some() {
            self.feed(Input::Panic, now);
        }
        if let Some(scope) = scope {
            // Stops held for a GO's pictures to open go with everything else, not after it.
            if matches!(scope, Scope::All) {
                let end = (self.doc.model.engine().panic_end()).filter(|e| panic && *e > now);
                self.release_held_stops(end);
            }
            self.silence_orphans(scope, now);
        }
        // QLab 5 manual p. 227: a panic takes down the black of every stage that keeps it,
        // once the pictures on it have faded.
        if panic {
            let stages: Vec<_> = self.doc.model.ws().stages.iter().map(|s| s.id).collect();
            self.eng.release_stages(stages);
        }
    }

    /// Stops voices still sounding for cues that no longer own them: a tail an underrun made
    /// longer than the action's known length, after the engine completed the action on its
    /// planned end. The engine has nothing left to stop there, so a
    /// Panic, a hard stop or a reset would leave it sounding.
    pub(super) fn silence_orphans(&mut self, scope: Scope, now: SampleTime) {
        let engine = self.doc.model.engine();
        let owned = |cue: CueId, run: openlab_core::RunId| {
            engine.run_of(cue) == Some(run)
                && matches!(
                    engine.state(cue),
                    CueState::Running | CueState::Paused | CueState::Fading | CueState::Stopping
                )
        };
        let in_scope = |cue: CueId| match scope {
            Scope::All => true,
            Scope::Cue(root) => {
                root == cue
                    || self
                        .doc
                        .model
                        .ws()
                        .find_cue(root)
                        .is_some_and(|r| descendants(r.children()).any(|c| c.id == cue))
            }
        };
        let orphans = self
            .doc
            .voices
            .orphans(|cue, run| in_scope(cue) && !owned(cue, run));
        if orphans.is_empty() {
            return;
        }
        // A Panic fades them out with everything else, ending on the panic's end; otherwise
        // (or past it) they are cut at once.
        let fade = match (scope, self.doc.model.engine().panic_end()) {
            (Scope::All, Some(end)) if end > now => {
                openlab_audio::Fade::new(end - now, voices::to_curve(openlab_core::PANIC_CURVE))
            }
            _ => openlab_audio::Fade::NONE,
        };
        let floor = self.stop_floor();
        let commands = orphans
            .into_iter()
            .map(|voice| {
                let at = self.doc.voices.stop_date(voice, now, floor);
                (at, CommandKind::StopVoice { voice, fade })
            })
            .collect();
        self.send_commands(commands);
    }
}

/// What a message stops everything in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stopped {
    /// Every open doc (Esc).
    All,
    Doc(DocId),
}

impl Stopped {
    pub(super) fn covers(self, doc: DocId) -> bool {
        self == Self::All || self == Self::Doc(doc)
    }
}

/// Whether a transport action that waited in a line of its own (OSC, MIDI) as everything was
/// stopped is still carried out after: only one that does no more than move a playhead. Any
/// other was sent before the stop, and would play, or act on, a show that is stopped.
pub(super) fn outlives_a_stop(action: &TransportAction) -> bool {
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

impl Control {
    /// What `msg` stops everything in, if it does (a panic, Stop All, Reset All).
    pub(super) fn stops(&self, msg: &Inbox) -> Option<Stopped> {
        let (doc, message) = match msg {
            Inbox::Osc(msg) => return self.stops(msg),
            Inbox::Conn { doc, message, .. } => (*doc, message),
            Inbox::Client { message, .. } => (self.docs.first().map(|d| d.id), message),
            _ => return None,
        };
        match message {
            ClientMessage::Panic { .. } => Some(Stopped::All),
            ClientMessage::Transport {
                action:
                    TransportAction::Panic
                    | TransportAction::StopAll
                    | TransportAction::HardStopAll
                    | TransportAction::ResetAll,
                ..
            } => Some(doc.map_or(Stopped::All, Stopped::Doc)),
            _ => None,
        }
    }

    /// App-scope Panic (Esc): every open doc panics, as a `panic` transport in
    /// each would (twice within the fade is a hard stop in each).
    pub fn panic_all(&mut self) {
        self.each_doc(|cx| {
            let now = cx.now();
            cx.transport(TransportAction::Panic, now);
        });
        self.eng.outputs.pump();
    }

    /// App-scope hotkey (QLab 5 fires a hotkey in every open workspace, in
    /// front or not): every cue of every doc with this hotkey starts, as the app's `start`
    /// for each would. A doc whose transport keys use it starts nothing (the workspace action
    /// wins); that action is the front window's, not the engine's.
    pub fn hotkey(&mut self, hotkey: &openlab_core::Hotkey) {
        self.each_doc(|cx| {
            let now = cx.now();
            for cue in cx.doc.model.ws().cues_with_hotkey(hotkey) {
                cx.transport(TransportAction::Start { cue }, now);
            }
        });
        self.eng.outputs.pump();
    }

    /// App-scope hotkey release: the release (`trigger_released`) of every cue of every doc
    /// with this hotkey (a cue whose second trigger is not on release ignores it).
    pub fn hotkey_released(&mut self, hotkey: &openlab_core::Hotkey) {
        self.each_doc(|cx| {
            let now = cx.now();
            for cue in cx.doc.model.ws().cues_with_hotkey(hotkey) {
                cx.transport(TransportAction::TriggerReleased { cue }, now);
            }
        });
        self.eng.outputs.pump();
    }
}

/// The cue-engine input for a transport action (docs/protocol.md, Transport actions); `None`
/// for a `batch`, which is one input per item.
pub fn transport_input(action: TransportAction) -> Option<Input> {
    Some(match action {
        TransportAction::Batch { .. } => return None,
        TransportAction::Go { list } => Input::Go { list },
        TransportAction::Panic => Input::Panic,
        TransportAction::GoFrom { list, cue } => Input::GoFrom { list, cue },
        TransportAction::StopAll | TransportAction::HardStopAll => Input::StopAll,
        TransportAction::PanicCue { cue } => Input::PanicCue { cue },
        TransportAction::PauseAll => Input::PauseAll,
        TransportAction::ResumeAll => Input::ResumeAll,
        TransportAction::ResetAll => Input::ResetAll,
        TransportAction::SetPlayhead { list, cue } => Input::SetPlayhead { list, cue },
        TransportAction::SetPlayheadByNumber { list, number } => {
            Input::SetPlayheadByNumber { list, number }
        }
        TransportAction::PlayheadNext { list } => Input::PlayheadNext { list },
        TransportAction::PlayheadPrevious { list } => Input::PlayheadPrevious { list },
        TransportAction::PlayheadNextSequence { list } => {
            Input::PlayheadSequence { list, down: true }
        }
        TransportAction::PlayheadPreviousSequence { list } => {
            Input::PlayheadSequence { list, down: false }
        }
        TransportAction::Start { cue } => Input::Start { cue },
        TransportAction::Stop { cue, fade_out } => Input::Stop { cue, fade_out },
        TransportAction::HardStop { cue } => Input::Stop {
            cue,
            fade_out: None,
        },
        TransportAction::Pause { cue } => Input::Pause { cue },
        TransportAction::Resume { cue } => Input::Resume { cue },
        TransportAction::Load { cue, at } => Input::Load { cue, time: at },
        TransportAction::Seek { cue, position } => Input::Seek { cue, position },
        TransportAction::Reset { cue } => Input::Reset { cue },
        TransportAction::RevertFade { cue } => Input::RevertFade { cue },
        TransportAction::TriggerReleased { cue } => Input::TriggerReleased { cue },
        TransportAction::Preview { cue } => Input::Preview { cue },
        TransportAction::StopPreview { cue } => Input::StopPreview { cue },
    })
}

/// Which voices a transport action must silence besides what the engine stops.
#[derive(Clone, Copy)]
pub(super) enum Scope {
    All,
    Cue(CueId),
}

fn orphan_scope(action: &TransportAction) -> Option<Scope> {
    match action {
        TransportAction::Panic
        | TransportAction::StopAll
        | TransportAction::HardStopAll
        | TransportAction::ResetAll => Some(Scope::All),
        TransportAction::HardStop { cue }
        | TransportAction::Reset { cue }
        | TransportAction::Stop {
            cue,
            fade_out: None,
        } => Some(Scope::Cue(*cue)),
        _ => None,
    }
}
