// SPDX-License-Identifier: GPL-3.0-or-later

//! Transport actions (GO, stop, pause, panic, hotkeys): what each feeds the cue engine, and the
//! orphaned voices a stop or panic must silence itself.

use std::collections::{HashSet, VecDeque};

use openlab_audio::CommandKind;
use openlab_core::protocol::{ClientMessage, TransportAction};
use openlab_core::{CueId, CueIndex, CueState, Input, SampleTime, Workspace, descendants};

use super::fire::Fired;
use super::midi::MidiNews;
use super::voices::Effects;
use super::{Control, DocCx, DocId, Flow, Inbox, voices};

/// Whose press a transport action is.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    Operator,
    /// Incoming timecode's: it moves the show, never a cue being auditioned.
    Timecode,
    /// The operator's, ahead of its turn: a stop of everything that runs now (`runner`).
    Early,
}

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
            let mut actions = actions.into_iter().peekable();
            loop {
                let mut stops = Vec::new();
                while let Some(stop) = actions.next_if(stops_one) {
                    stops.push(stop);
                }
                self.stop_each(stops, &mut panicked, now);
                let Some(item) = actions.next() else { break };
                if item.batch_cue().is_some() {
                    self.transport_one(item, now, Press::Operator);
                }
            }
            return;
        }
        self.transport_one(action, now, Press::Operator);
    }

    /// The stops of a batch that follow each other, in one call of the cue engine.
    /// `panicked`: a `panic_cue` of the batch came before.
    fn stop_each(&mut self, stops: Vec<TransportAction>, panicked: &mut bool, now: SampleTime) {
        if stops.is_empty() {
            return;
        }
        for stop in &stops {
            self.observe_transport(stop);
        }
        // One that fades leaves no voice behind that its cue does not own.
        let cut: HashSet<CueId> = (stops.iter().filter_map(orphan_scope))
            .filter_map(|scope| match scope {
                Scope::Cue(cue) => Some(cue),
                Scope::All | Scope::Cues(_) => None,
            })
            .collect();
        let inputs = (stops.into_iter())
            .filter_map(transport_input)
            .map(|input| match input {
                Input::PanicCue { cue } if std::mem::replace(panicked, true) => {
                    Input::PanicCueInBatch { cue }
                }
                input => input,
            })
            .collect();
        self.feed(Input::Each { inputs }, now);
        self.silence_orphans(Scope::Cues(&cut), now);
        self.silence_audition_orphans(Scope::Cues(&cut), now);
    }

    /// A list's incoming timecode stops, pauses, resumes, loads or starts a cue of the show.
    pub(super) fn timecode_transport(&mut self, action: TransportAction, now: SampleTime) {
        self.transport_one(action, now, Press::Timecode);
    }

    /// One transport action.
    fn transport_one(&mut self, action: TransportAction, now: SampleTime, press: Press) {
        // A seek names a time in the cue's file; the cue engine counts a Video cue's into its
        // action, where its plan (trims, slices, loops) first stands there.
        let action = match action {
            TransportAction::Seek { cue, position } if self.is_video(cue) => {
                match self.seek_point(cue, position) {
                    Some(position) => TransportAction::Seek { cue, position },
                    // A still, or a movie not probed: no point to go to.
                    None => return,
                }
            }
            action => action,
        };
        let scope = orphan_scope(&action);
        let panic = matches!(action, TransportAction::Panic);
        let cuts = matches!(
            action,
            TransportAction::HardStopAll | TransportAction::ResetAll
        );
        if press != Press::Early {
            self.observe_transport(&action);
        }
        let started = match &action {
            TransportAction::StartList { list } => Some(*list),
            _ => None,
        };
        if let Some(input) = transport_input(action) {
            let input = match input {
                Input::StartList { list, .. } => Input::StartList {
                    list,
                    room: self.eng.cart_room(),
                },
                input if press == Press::Timecode => Input::InShow(Box::new(input)),
                Input::Panic if press == Press::Operator => {
                    match self.eng.take_early(self.doc.id) {
                        None => Input::Panic,
                        Some(Early::Fades) => Input::PanicAgain,
                        Some(Early::Cut) => Input::HardStopAll,
                    }
                }
                input => input,
            };
            self.feed(input, now);
        }
        if let Some(list) = started {
            self.observe_cart_load(list);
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
                let mut fx = Effects::default();
                self.release_held_stops(end, &mut fx);
                self.follow(fx, now);
                if press != Press::Timecode {
                    self.release_held_audition_stops(end, now);
                }
            }
            self.silence_orphans(scope, now);
            // Incoming timecode stops the show alone.
            if press != Press::Timecode {
                self.silence_audition_orphans(scope, now);
            }
        }
        // A panic within the fade of the one before cuts everything, as a hard stop does.
        if cuts || (panic && self.doc.model.engine().panic_end().is_none()) {
            self.eng.sweep(self.doc.id, now);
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
    /// Panic, a hard stop or a reset would leave it sounding. What the engine lets ring of such a
    /// cue's effects rings on.
    pub(super) fn silence_orphans(&mut self, scope: Scope<'_>, now: SampleTime) {
        let engine = self.doc.model.engine();
        let owned = |cue: CueId, run: openlab_core::RunId| {
            engine.run_of(cue) == Some(run)
                && matches!(
                    engine.state(cue),
                    CueState::Running | CueState::Paused | CueState::Fading | CueState::Stopping
                )
        };
        let in_scope = |cue: CueId| scope.holds(cue, self.doc.model.ws(), self.doc.media.index());
        let orphans = self
            .doc
            .voices
            .orphans(|cue, run| !owned(cue, run) && in_scope(cue));
        if orphans.is_empty() {
            return;
        }
        let fade = self.orphan_fade(scope, now);
        let floor = self.stop_floor();
        let mut fx = Effects::default();
        for (voice, run, plays) in orphans {
            let at = self.doc.voices.stop_date(voice, now, floor);
            if !self.doc.model.engine().lets_ring(run) {
                fx.commands
                    .push((at, CommandKind::StopVoice { voice, fade }));
            } else if plays && fade.frames == 0 {
                // Its own sound goes; the engine stops what rings where it is to stop.
                self.doc.voices.release_voice(voice, at, &mut fx);
            }
        }
        self.follow(fx, now);
    }

    /// How orphaned voices go: a Panic fades them out with everything else, ending on the
    /// panic's end; otherwise (or past it) they are cut at once.
    pub(super) fn orphan_fade(&self, scope: Scope<'_>, now: SampleTime) -> openlab_audio::Fade {
        match (scope, self.doc.model.engine().panic_end()) {
            (Scope::All, Some(end)) if end > now => {
                openlab_audio::Fade::new(end - now, voices::to_curve(openlab_core::PANIC_CURVE))
            }
            _ => openlab_audio::Fade::NONE,
        }
    }
}

/// What a panic did as it arrived, for its turn: the same press, not a second one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Early {
    Fades,
    /// It came in the fade of another.
    Cut,
}

/// What a stop, pause or reset of the whole show does as it arrives: a reset only its stop, as the
/// messages before it still go by the playheads. `None` for any other action.
pub(super) fn early(action: &TransportAction) -> Option<TransportAction> {
    match action {
        TransportAction::Panic
        | TransportAction::StopAll
        | TransportAction::HardStopAll
        | TransportAction::PauseAll => Some(action.clone()),
        TransportAction::ResetAll => Some(TransportAction::HardStopAll),
        _ => None,
    }
}

impl super::Engine {
    fn take_early(&mut self, doc: DocId) -> Option<Early> {
        let at = self.early.iter().position(|(d, _)| *d == doc)?;
        self.early.remove(at).map(|(_, early)| early)
    }
}

impl Control {
    /// Handles a message whose stop was carried out as it arrived ([`Self::stop_early`]).
    pub(super) fn handle_after(&mut self, msg: Inbox, early: VecDeque<(DocId, Early)>) -> Flow {
        self.eng.early = early;
        let flow = self.handle(msg);
        self.eng.early.clear();
        flow
    }

    /// Carries out a stop of the whole show in `msg` on what runs now, ahead of its turn, at which it
    /// is carried out again for what the messages before it have started by then. Returns what its
    /// panics did.
    pub(super) fn stop_early(&mut self, msg: &Inbox) -> VecDeque<(DocId, Early)> {
        let mut did = VecDeque::new();
        for (doc, action) in self.stops_in(msg) {
            let Some(mut cx) = self.cx_of(doc) else {
                continue;
            };
            let now = cx.now();
            let panic = action == TransportAction::Panic;
            cx.transport_one(action, now, Press::Early);
            if panic {
                let fades = cx.doc.model.engine().panic_end().is_some();
                did.push_back((doc, if fades { Early::Fades } else { Early::Cut }));
            }
            self.eng.outputs.pump();
        }
        did
    }

    /// The stops of a whole show that `msg` asks for, in order.
    fn stops_in(&mut self, msg: &Inbox) -> Vec<(DocId, TransportAction)> {
        let (doc, message) = match msg {
            Inbox::Conn { doc, message, .. } => (*doc, message),
            Inbox::Client { message, .. } => (self.docs.first().map(|d| d.id), message),
            Inbox::BesideRemote { message, .. } => (None, message),
            Inbox::Guest(mail) => return self.guest_stop_in(mail).into_iter().collect(),
            Inbox::Midi(MidiNews::Input(packet)) => return self.midi_stops_in(packet),
            _ => return Vec::new(),
        };
        let action = match message {
            ClientMessage::Panic { .. } => TransportAction::Panic,
            ClientMessage::Transport { action, .. } => match early(action) {
                Some(action) => match doc {
                    Some(doc) => return vec![(doc, action)],
                    // On the app connection only a panic is one of every show.
                    None if action == TransportAction::Panic => action,
                    None => return Vec::new(),
                },
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        (self.docs.iter()).map(|d| (d.id, action.clone())).collect()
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
    /// front or not): every cue, cue list and cart of every doc with this hotkey starts, as the app's `start`
    /// for each would. A doc whose transport keys use it starts nothing (the workspace action
    /// wins); that action is the front window's, not the engine's.
    pub fn hotkey(&mut self, hotkey: &openlab_core::Hotkey) {
        self.each_doc(|cx| {
            let now = cx.now();
            let ws = cx.doc.model.ws();
            let (lists, cues) = (ws.lists_with_hotkey(hotkey), ws.cues_with_hotkey(hotkey));
            cx.fire(
                Fired {
                    lists,
                    cues,
                    ..Fired::default()
                },
                now,
            );
        });
        self.eng.outputs.pump();
    }

    /// App-scope hotkey release: the release (`trigger_released`) of every cue and list of every doc
    /// with this hotkey (a cue whose second trigger is not on release ignores it).
    pub fn hotkey_released(&mut self, hotkey: &openlab_core::Hotkey) {
        self.each_doc(|cx| {
            let now = cx.now();
            let ws = cx.doc.model.ws();
            let (lists, cues) = (ws.lists_with_hotkey(hotkey), ws.cues_with_hotkey(hotkey));
            cx.fire(
                Fired {
                    released_lists: lists,
                    released: cues,
                    ..Fired::default()
                },
                now,
            );
        });
        self.eng.outputs.pump();
    }
}

/// The cue-engine input for a transport action (docs/protocol.md, Transport actions); `None`
/// for a `batch`, which is one input per item.
pub fn transport_input(action: TransportAction) -> Option<Input> {
    Some(match action {
        TransportAction::Batch { .. } => return None,
        TransportAction::Go { list, audition } if audition => Input::AuditionGo { list },
        TransportAction::GoFrom {
            list,
            cue,
            audition,
        } if audition => Input::AuditionGoFrom { list, cue },
        TransportAction::Start { cue, audition } if audition => Input::AuditionStart { cue },
        TransportAction::Preview { cue, audition } if audition => Input::AuditionPreview { cue },
        TransportAction::Go { list, .. } => Input::Go { list },
        TransportAction::Panic => Input::Panic,
        TransportAction::GoFrom { list, cue, .. } => Input::GoFrom { list, cue },
        TransportAction::StopAll => Input::StopAll,
        TransportAction::HardStopAll => Input::HardStopAll,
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
        TransportAction::Start { cue, .. } => Input::Start { cue },
        TransportAction::Stop { cue, fade_out } => Input::Stop { cue, fade_out },
        TransportAction::HardStop { cue } => Input::HardStop { cue },
        TransportAction::Pause { cue } => Input::Pause { cue },
        TransportAction::Resume { cue } => Input::Resume { cue },
        TransportAction::Load { cue, at } => Input::Load { cue, time: at },
        TransportAction::Seek { cue, position } => Input::Seek { cue, position },
        TransportAction::Reset { cue } => Input::Reset { cue },
        TransportAction::RevertFade { cue } => Input::RevertFade { cue },
        TransportAction::TriggerReleased { cue } => Input::TriggerReleased { cue },
        // `transport_one` gives the room there is.
        TransportAction::StartList { list } => Input::StartList { list, room: 0 },
        TransportAction::ListTriggerReleased { list } => Input::ListTriggerReleased { list },
        TransportAction::Preview { cue, .. } => Input::Preview { cue },
        TransportAction::StopPreview { cue } => Input::StopPreview { cue },
    })
}

/// Which voices a transport action must silence besides what the engine stops.
#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    All,
    Cue(CueId),
    Cues(&'a HashSet<CueId>),
}

impl Scope<'_> {
    pub(super) fn holds(self, cue: CueId, ws: &Workspace, index: &CueIndex) -> bool {
        match self {
            Self::All => true,
            Self::Cues(roots) => {
                roots.contains(&cue) || index.ancestors(cue).any(|at| roots.contains(&at))
            }
            Self::Cue(root) => {
                root == cue
                    || ws
                        .find_cue(root)
                        .is_some_and(|r| descendants(r.children()).any(|c| c.id == cue))
            }
        }
    }
}

/// Whether an action stops, pauses or panics one cue: what [`Input::Each`] takes.
fn stops_one(action: &TransportAction) -> bool {
    matches!(
        action,
        TransportAction::Stop { .. }
            | TransportAction::HardStop { .. }
            | TransportAction::PanicCue { .. }
            | TransportAction::Pause { .. }
    )
}

fn orphan_scope(action: &TransportAction) -> Option<Scope<'static>> {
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
