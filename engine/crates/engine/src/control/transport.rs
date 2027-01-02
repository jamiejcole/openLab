// SPDX-License-Identifier: GPL-3.0-or-later

//! Transport actions (GO, stop, pause, panic, hotkeys): what each feeds the cue engine, and the
//! orphaned voices a stop or panic must silence itself.

use std::collections::HashSet;

use openlab_audio::CommandKind;
use openlab_core::protocol::{LogLevel, Mover, TransportAction};
use openlab_core::{CueId, CueIndex, CueState, Input, SampleTime, Workspace, descendants};

use super::ahead::{CALLED_OFF, CalledOff, called_off};
use super::fire::Fired;
use super::hush::stops_all;
use super::voices::Effects;
use super::{Control, DocCx, Engine, voices};
use crate::osc::events::{ShowEvent, WholeShow};

/// Whose press a transport action is.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    Operator,
    /// Incoming timecode's: it moves the show, never a cue being auditioned.
    Timecode,
}

impl DocCx<'_> {
    /// A transport action on this doc (from its client, or an app-scope panic or hotkey).
    pub(super) fn transport(&mut self, action: TransportAction, now: SampleTime) {
        if self.calls_off(&action).is_some() {
            return;
        }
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
        let inputs = (stops.iter().cloned())
            .filter_map(transport_input)
            .map(|input| match input {
                Input::PanicCue { cue } if std::mem::replace(panicked, true) => {
                    Input::PanicCueInBatch { cue }
                }
                input => input,
            })
            .collect();
        self.feed(Input::Each { inputs }, now);
        if self.stop_to_come() {
            self.hush_cues(&stops, true, now);
        }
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
            TransportAction::Scrub { cue, to, of } => match self.scrub_point(cue, to, of) {
                Some((to, of)) => TransportAction::Scrub { cue, to, of },
                // It ended a moment before, or its row counts something else now.
                None => return self.observe_transport(&action),
            },
            action => action,
        };
        let scope = orphan_scope(&action);
        self.observe_transport(&action);
        // Every way to the whole show passes here once, before anything of it is done.
        if let Some(whole) = WholeShow::of(&action).filter(|_| press == Press::Operator) {
            self.tell_listeners(ShowEvent::Whole(whole));
        }
        // Timecode stops cues, never the whole show.
        let whole = press == Press::Operator && stops_all(&action);
        let arrived = whole && self.stopped_all();
        // The work due before it takes its time.
        let hushed = whole && !arrived && self.doc.model.engine().is_due(now);
        if hushed {
            self.hush(&action);
        }
        // The apps are told whose move of a playhead it is; a guest's own link says it is theirs.
        let guest = self.doc.guest_acts;
        let mover = (press == Press::Operator)
            .then(|| guest.map_or(Mover::You, |guest| Mover::Person(guest.0)));
        let before = self.moves(mover);
        if let Some(input) = transport_input(action.clone()) {
            let input = match input {
                Input::StartList { list, .. } => Input::StartList {
                    list,
                    room: self.eng.cart_room(),
                },
                input if press == Press::Timecode => Input::InShow(Box::new(input)),
                input => input,
            };
            self.feed(input, now);
        }
        self.mover_waits(before);
        if whole {
            if self.doc.model.engine().stops_of_all() > 0 {
                self.stop_waits(action, arrived, hushed);
                return;
            }
            self.after_stop_of_all(&action, now);
            if hushed {
                self.hush_ends();
            }
            return;
        }
        // Incoming timecode stops the show alone.
        let auditions = press != Press::Timecode;
        if self.stop_to_come() {
            self.hush_cues(std::slice::from_ref(&action), auditions, now);
        }
        if let Some(scope) = scope {
            self.silence_orphans(scope, now);
            if auditions {
                self.silence_audition_orphans(scope, now);
            }
        }
    }

    /// What a stop of the whole show leaves to do here once the cue engine has made it.
    pub(super) fn after_stop_of_all(&mut self, action: &TransportAction, now: SampleTime) {
        let panic = matches!(action, TransportAction::Panic { .. });
        let cuts = matches!(
            action,
            TransportAction::HardStopAll | TransportAction::ResetAll
        );
        // While no device plays a panic fade could only play once one is back, so it stops
        // everything at once: a second Panic within the fade is a hard stop (unless this one
        // already was).
        if panic && self.eng.outputs.is_frozen() && self.doc.model.engine().panic_end().is_some() {
            self.feed(Input::PANIC, now);
        }
        // Stops held for a GO's pictures to open go with everything else, not after it.
        let end = (self.doc.model.engine().panic_end()).filter(|e| panic && *e > now);
        let mut fx = Effects::default();
        self.release_held_stops(end, &mut fx);
        self.follow(fx, now);
        self.release_held_audition_stops(end, now);
        self.silence_orphans(Scope::All, now);
        self.silence_audition_orphans(Scope::All, now);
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

impl DocCx<'_> {
    /// Whether everything here was stopped while the message under way waited.
    pub(super) fn is_stopped_since(&self) -> bool {
        (self.eng.stopped_since.iter()).any(|(doc, _)| *doc == self.doc.id)
    }

    /// Whether `action` is called off by a stop of everything that came while it waited; told to the
    /// log if it would have started something.
    pub(super) fn calls_off(&mut self, action: &TransportAction) -> Option<CalledOff> {
        let id = self.doc.id;
        let (_, reset) = *(self.eng.stopped_since.iter()).find(|(doc, _)| *doc == id)?;
        let off = called_off(action, reset)?;
        if off == CalledOff::Refused {
            self.tell_called_off();
        }
        Some(off)
    }

    pub(super) fn tell_called_off(&mut self) {
        self.eng.called_off_told += 1;
        let now = self.eng.config.clock.now_ms();
        if let Some(count) = self.eng.called_off.hit(now, 1) {
            self.eng.say_called_off(count);
        }
    }
}

impl Engine {
    /// The starts called off that the log has not been told of, once it is time.
    pub(super) fn report_called_off(&mut self) {
        if let Some(count) = self.called_off.due(self.config.clock.now_ms()) {
            self.say_called_off(count);
        }
    }

    fn say_called_off(&mut self, count: u64) {
        let text = format!("{count} GOs or starts were dropped: {CALLED_OFF}");
        self.log(LogLevel::Info, text);
    }
}

impl Control {
    /// App-scope Panic (Esc): every open doc panics, as a `panic` transport in
    /// each would (twice within the fade is a hard stop in each).
    pub fn panic_all(&mut self) {
        self.panic_all_over(None);
    }

    /// [`Self::panic_all`], over `over` seconds if it says so.
    pub(super) fn panic_all_over(&mut self, over: Option<f64>) {
        self.each_doc(|cx| {
            let now = cx.now();
            cx.transport(TransportAction::Panic { over }, now);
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
            // Whoever pressed it is here.
            let before = cx.moves(Some(Mover::You));
            cx.fire(
                Fired {
                    lists,
                    cues,
                    ..Fired::default()
                },
                now,
            );
            cx.mover_waits(before);
        });
        self.eng.outputs.pump();
    }

    /// App-scope hotkey release: the release (`trigger_released`) of every cue and list of every doc
    /// with this hotkey (a cue whose second trigger is not on release ignores it), those that `goes` says.
    pub fn hotkey_released(
        &mut self,
        hotkey: &openlab_core::Hotkey,
        goes: impl Fn(&TransportAction, &Workspace) -> bool,
    ) {
        self.each_doc(|cx| {
            let now = cx.now();
            let ws = cx.doc.model.ws();
            let (mut lists, mut cues) = (ws.lists_with_hotkey(hotkey), ws.cues_with_hotkey(hotkey));
            lists.retain(|list| goes(&TransportAction::ListTriggerReleased { list: *list }, ws));
            cues.retain(|cue| goes(&TransportAction::TriggerReleased { cue: *cue }, ws));
            // Whoever pressed it is here.
            let before = cx.moves(Some(Mover::You));
            cx.fire(
                Fired {
                    released_lists: lists,
                    released: cues,
                    ..Fired::default()
                },
                now,
            );
            cx.mover_waits(before);
        });
        self.eng.outputs.pump();
    }
}

/// The cue-engine input for a transport action (docs/protocol.md, Transport actions); `None`
/// for a `batch`, which is one input per item.
pub fn transport_input(action: TransportAction) -> Option<Input> {
    Some(match action {
        // What becomes of a GO on what was seen is settled before (`seen.rs`).
        TransportAction::Batch { .. } | TransportAction::GoSeen { .. } => return None,
        TransportAction::Go { list, audition } if audition => Input::AuditionGo { list },
        TransportAction::GoFrom {
            list,
            cue,
            audition,
        } if audition => Input::AuditionGoFrom { list, cue },
        TransportAction::Start { cue, audition } if audition => Input::AuditionStart { cue },
        TransportAction::Preview { cue, audition } if audition => Input::AuditionPreview { cue },
        TransportAction::Go { list, .. } => Input::Go { list },
        TransportAction::Panic { over } => Input::Panic { over },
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
        TransportAction::Scrub { cue, to, of } => Input::Scrub { cue, to, of },
        TransportAction::Reset { cue } => Input::Reset { cue },
        TransportAction::RevertFade { cue } => Input::RevertFade { cue },
        TransportAction::PlaylistNext { cue } => Input::PlaylistSkip { cue, back: false },
        TransportAction::PlaylistPrevious { cue } => Input::PlaylistSkip { cue, back: true },
        TransportAction::PlaylistGo { cue, child } => Input::PlaylistGo { cue, child },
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
        TransportAction::HardStop { cue }
        | TransportAction::Reset { cue }
        | TransportAction::Stop {
            cue,
            fade_out: None,
        } => Some(Scope::Cue(*cue)),
        _ => None,
    }
}
