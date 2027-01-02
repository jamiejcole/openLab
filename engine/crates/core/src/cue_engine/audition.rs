// SPDX-License-Identifier: GPL-3.0-or-later

//! Auditions (PB-09): cues tried on outputs of their own while the show runs.
//!
//! The show's engine holds a second [`CueEngine`] for them, with its own runs, fades, levels,
//! ducks, tails and queue. A cue reaches another only through the runs of the engine it is
//! in, so an auditioned Stop, Fade or duck cannot find a cue playing in the show, nor the show's
//! one that is auditioning, and what a cue starts (its continue, a group's children) plays where
//! the cue does. The two meet in three places only, all here: an audition does not start a cue
//! that is playing in the show ([`CueEngine::takes`]), a cue started in the show ends its audition
//! ([`CueEngine::yield_to_show`]), and what clients are told of a cue is one state
//! ([`CueEngine::merge`]).
//!
//! The second engine costs nothing while nothing auditions: it sleeps, without the model's
//! problems, and wakes with the first audition.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::audition::{AuditionOutput, AuditionOutputs, AuditionPatchCues, AuditionVideo};
use crate::cue::{Cue, CueKind, FadeCurve, FadeSpec, OthersScope};
use crate::model::{CueId, Workspace};

use super::broken::Problems;
use super::group::descendants;
use super::level::LevelRamp;
use super::list_target::{Ask, Begin};
use super::operations::StopHow;
use super::others::in_scope;
use super::preview::{PREVIEW_RUN_BASE, PREVIEW_STOP_FADE_SECONDS};
use super::queue::How;
use super::run::{Slot, Voice};
use super::time::SampleTime;
use super::types::{
    Action, AuditionLimit, BrokenReason, CueState, EngineConfig, EngineWarning, Input, RunId,
};
use super::{Ctx, CueEngine};

/// Set in the id of every audition's run and preview, and in none of the show's (those count up
/// from 1, its previews from [`PREVIEW_RUN_BASE`]).
const AUDITION_BIT: u64 = 1 << 62;

/// Whether `run` is a run or a preview of an audition, not of the show.
pub fn is_audition_run(run: RunId) -> bool {
    run.0 & AUDITION_BIT != 0
}

/// Nothing is heard, shown or sent: where an audition goes that says nothing of its outputs.
const NOWHERE: AuditionOutputs = AuditionOutputs {
    audio: AuditionOutput::None,
    video: AuditionVideo::None,
    midi: AuditionOutput::None,
    timecode: AuditionOutput::None,
    network: AuditionOutput::None,
    patch_cues: AuditionPatchCues::None,
};

/// Where a cue plays.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Route {
    Show,
    /// On these outputs: the workspace's as the audition began, for all that it starts.
    Audition(AuditionOutputs),
}

impl Route {
    /// `message`, a `SendNetwork` or `SendMidi`, as it goes out on this route; `None`: nowhere.
    pub fn send(self, message: Action) -> Option<Action> {
        let Self::Audition(outputs) = self else {
            return Some(message);
        };
        match message {
            Action::SendNetwork {
                cue,
                at,
                destination,
                message,
            } => Some(Action::SendNetwork {
                cue,
                at,
                destination: match outputs.network {
                    AuditionOutput::Unchanged => destination,
                    AuditionOutput::Patch(patch) => patch,
                    AuditionOutput::None => return None,
                },
                message,
            }),
            Action::SendMidi {
                cue,
                at,
                patch,
                bytes,
            } => Some(Action::SendMidi {
                cue,
                at,
                patch: match outputs.midi {
                    AuditionOutput::Unchanged => patch,
                    AuditionOutput::Patch(patch) => patch,
                    AuditionOutput::None => return None,
                },
                bytes,
            }),
            _ => None,
        }
    }

    /// Whether a cue aimed at an output patch acts on it.
    pub fn moves_patches(self) -> bool {
        match self {
            Self::Show => true,
            Self::Audition(outputs) => outputs.patch_cues == AuditionPatchCues::Unchanged,
        }
    }
}

/// The work of one ask: a call of each engine, whatever it does.
const ASK_WORK: usize = 200;

/// What the engine of the auditions holds besides its runs.
#[derive(Clone, Debug, Default)]
pub(super) struct Side {
    /// Something auditions: the engine holds the model's problems and hears every input.
    awake: bool,
    /// The workspace's audition outputs as of this call: what an audition begun in it takes.
    pub outputs_now: AuditionOutputs,
    /// Where each cue's run plays, and each cue's preview. Kept until the engine sleeps, so that
    /// what a run starts as it ends finds it.
    routes: BTreeMap<CueId, AuditionOutputs>,
    pub preview_routes: BTreeMap<CueId, AuditionOutputs>,
    /// The cues with a run in the show, and those being previewed on the show's outputs, as of
    /// this call.
    in_show: BTreeSet<CueId>,
    /// The cues the show has started in this call, those over at once too.
    started_in_show: Vec<CueId>,
    pub previewed_in_show: BTreeSet<CueId>,
    /// What the auditioned cues of this call ask of the show's playheads, in order.
    pub asks: Vec<Ask>,
    /// What one of those starts or loads here, at the next call.
    pub begin: Option<Begin>,
}

impl Side {
    /// The cues with a run in the show.
    pub(super) fn in_show(&self) -> &BTreeSet<CueId> {
        &self.in_show
    }
}

/// Whether `input`, or a part of it, asks for an audition.
fn asks_for_one(input: &Input) -> bool {
    match input {
        Input::Each { inputs } => inputs.iter().any(asks_for_one),
        input => matches!(
            input,
            Input::AuditionGo { .. }
                | Input::AuditionGoFrom { .. }
                | Input::AuditionStart { .. }
                | Input::AuditionPreview { .. }
        ),
    }
}

impl CueEngine {
    fn for_auditions(config: EngineConfig) -> Self {
        // Choices of its own, so an audition changes none the show makes.
        let config = EngineConfig {
            seed: config.seed ^ AUDITION_BIT,
            ..config
        };
        Self {
            side: Some(Side::default()),
            next_run: AUDITION_BIT + 1,
            next_seq: AUDITION_BIT,
            next_preview: AUDITION_BIT,
            cross_check: None,
            ..Self::new(config)
        }
    }

    /// The auditions' engine while something auditions.
    pub(super) fn awake(&self) -> Option<&Self> {
        (self.auditions.as_deref()).filter(|a| a.side.as_ref().is_some_and(|s| s.awake))
    }

    pub(super) fn awake_mut(&mut self) -> Option<&mut Self> {
        (self.auditions.as_deref_mut()).filter(|a| a.side.as_ref().is_some_and(|s| s.awake))
    }

    /// The engine whose run `run` is.
    pub(super) fn holder(&self, run: RunId) -> &Self {
        match self.awake() {
            Some(auditions) if is_audition_run(run) => auditions,
            _ => self,
        }
    }

    // ----- queries -----

    /// Whether the cue runs (pre-waiting through stopping) or is previewed as an audition. It can
    /// be previewed so while it plays in the show, and fades out for up to 50 ms after it was
    /// started there.
    pub fn is_auditioning(&self, cue: CueId) -> bool {
        self.awake()
            .is_some_and(|a| a.state(cue).is_active() || a.shows_preview(cue))
    }

    /// Every cue that runs or is previewed as an audition, in id order.
    pub fn auditioning(&self) -> impl Iterator<Item = CueId> + '_ {
        (self.awake().map(Self::own_auditioning).unwrap_or_default()).into_iter()
    }

    fn own_auditioning(&self) -> BTreeSet<CueId> {
        let running = (self.slots.iter())
            .filter(|(_, slot)| slot.state().is_active())
            .map(|(cue, _)| *cue);
        running.chain(self.shown_previews()).collect()
    }

    /// Every run and preview of the auditions with the outputs it plays on, waiting, loaded and
    /// paused ones too: what the binary fails (`Input::ActionFailed`) when one of those outputs is
    /// lost.
    pub fn audition_runs(&self) -> impl Iterator<Item = (CueId, RunId, AuditionOutputs)> + '_ {
        self.awake().into_iter().flat_map(|a| {
            let runs = (a.slots.keys()).filter_map(|cue| Some((*cue, a.run_of(*cue)?)));
            let previews = a.previews.iter().map(|(cue, p)| (*cue, p.run));
            runs.chain(previews)
                .map(|(cue, run)| (cue, run, a.outputs_of(cue, run)))
        })
    }

    /// The state of the cue's audition; idle without one.
    pub fn audition_state(&self, cue: CueId) -> CueState {
        match self.awake().and_then(|a| a.slots.get(&cue)) {
            Some(slot) => slot.state(),
            None => CueState::Idle,
        }
    }

    /// [`Self::fade_ramps`] of the cue's audition.
    pub fn audition_fade_ramps(&self, cue: CueId, at: SampleTime) -> Vec<LevelRamp> {
        (self.awake()).map_or_else(Vec::new, |a| a.fade_ramps(cue, at))
    }

    /// The one state a client draws for the cue: its audition's while it is active there and not in
    /// the show, else the show's ([`Self::state`]). For display: what drives the show goes by
    /// `state`.
    pub fn shown_state(&self, cue: CueId) -> CueState {
        if self.shows_audition(cue) {
            self.audition_state(cue)
        } else {
            self.state(cue)
        }
    }

    /// [`Self::shown_state`] of every cue that is not idle, in id order.
    pub fn shown_states(&self) -> impl Iterator<Item = (CueId, CueState)> + '_ {
        let mut all: BTreeMap<CueId, CueState> = self.cue_states().collect();
        for cue in self.auditioning() {
            if self.shows_audition(cue) {
                all.insert(cue, self.audition_state(cue));
            }
        }
        all.into_iter()
    }

    /// Whether what the cue shows is its audition: it is active there and not in the show.
    pub(crate) fn shows_audition(&self, cue: CueId) -> bool {
        self.awake().is_some_and(|a| a.state(cue).is_active()) && !self.counts(cue, self.state(cue))
    }

    /// Whether `state` says that the cue plays in the show: one a lost device left paused does
    /// not.
    fn counts(&self, cue: CueId, state: CueState) -> bool {
        state.is_active() && !(state == CueState::Paused && self.is_lost(cue))
    }

    // ----- one call of both engines -----

    /// Whether `input` concerns the auditions: something auditions, or it asks for one.
    pub(super) fn needs_auditions(&self, input: &Input) -> bool {
        self.awake().is_some() || asks_for_one(input)
    }

    /// A call that concerns the auditions: the show's part of it first, then theirs.
    pub(super) fn handle_both(
        &mut self,
        ws: &Workspace,
        input: Input,
        now: SampleTime,
    ) -> Vec<Action> {
        let before = self.awake().map(Self::own_auditioning).unwrap_or_default();
        let panic = self.panic;
        let (show, mut auditions) = self.split(input, ws);
        let shown = self.run(ws, show, now);
        // The cue an audition's GO starts, of this call or of one that waited.
        let begun = self.begun.take().map(|cue| Input::Start { cue });
        let begun = match auditions {
            Input::Tick => {
                auditions = begun.unwrap_or(Input::Tick);
                None
            }
            _ => begun,
        };
        let asked = !matches!(auditions, Input::Tick) || begun.is_some();
        if self.awake().is_none() && !asked {
            return shown;
        }
        let mut side = match self.auditions.take() {
            Some(side) => side,
            None => Box::new(Self {
                call_work: self.call_work,
                ..Self::for_auditions(self.config)
            }),
        };
        side.prepare(self, ws, panic);
        self.auditions = Some(side);
        let mut heard = Vec::new();
        let mut asks = VecDeque::from(self.run_auditions(ws, auditions, now, &mut heard));
        if let Some(begun) = begun {
            asks.extend(self.run_auditions(ws, begun, now, &mut heard));
        }
        // Each GO asked for may start a cue that asks for another. They wait while the show has
        // something due before them, or either engine has done its share.
        let mut cx = Ctx::bare(ws, now);
        while !self.short
            && self.how != How::Aside
            && self.awake().is_some_and(|a| !a.short)
            && self.spent < self.call_work
        {
            let Some(ask) = asks.pop_front() else { break };
            self.spent = self.spent.saturating_add(ASK_WORK);
            if let Some(begin) = self.carry_out(ask, &mut cx) {
                if let Some(auditions) = self.auditions.as_deref_mut() {
                    auditions.chain_work = auditions.chain_work.saturating_add(ASK_WORK);
                    if let Some(side) = &mut auditions.side {
                        side.begin = Some(begin);
                    }
                }
                asks.extend(self.run_auditions(ws, Input::Tick, now, &mut heard));
            }
        }
        if let Some(side) = self.auditions.as_mut().and_then(|a| a.side.as_mut()) {
            asks.extend(std::mem::take(&mut side.asks));
            side.asks = asks.into();
        }
        let mut out = self.merge(&before, shown, heard, now);
        out.append(&mut cx.out);
        if let Some(side) = self.auditions.as_deref_mut() {
            side.sleep_if_idle();
        }
        out
    }

    /// One call of the auditions' engine, its actions added to `heard`; what its cues ask of the
    /// show.
    fn run_auditions(
        &mut self,
        ws: &Workspace,
        input: Input,
        now: SampleTime,
        heard: &mut Vec<Action>,
    ) -> Vec<Ask> {
        let Some(mut side) = self.auditions.take() else {
            return Vec::new();
        };
        // The live levels of the output patches and the temporary targets are the show's; an
        // auditioned cue told to act on them acts on those.
        self.share(&mut side);
        (side.how, side.spent) = (self.how, self.spent);
        (side.pressed, side.guest) = (self.pressed, self.guest);
        let paused = |side: &Self, cue| side.state(cue) == CueState::Paused;
        let of_go = |is: &dyn Fn(CueId) -> bool| self.audition_go.is_some_and(|(_, cue)| is(cue));
        let was_paused = of_go(&|cue| paused(&side, cue));
        let was_active = of_go(&|cue| side.state(cue).is_active());
        let did = side.run(ws, input, now);
        if let Some((list, cue)) = self.audition_go {
            // One that ran already may have gone on to its next child.
            let started = side.started.contains(&cue) || was_active && !side.started.is_empty();
            if started || was_paused && !paused(&side, cue) {
                heard.push(Action::Went {
                    list,
                    cue,
                    audition: true,
                });
                self.audition_go = None;
            } else if self.begun.is_none() && !side.short {
                self.audition_go = None;
            }
        }
        heard.extend(did);
        self.spent = side.spent;
        self.share(&mut side);
        // What it armed or disarmed counts for the GOs it asks for.
        self.armed.clone_from(&side.armed);
        self.armed_lists.clone_from(&side.armed_lists);
        for act in std::mem::take(&mut side.list_acts) {
            self.note_act(act.by, act.list, act.came);
        }
        let asks = (side.side.as_mut()).map(|s| std::mem::take(&mut s.asks));
        self.auditions = Some(side);
        asks.unwrap_or_default()
    }

    /// Swaps what the two engines share.
    fn share(&mut self, side: &mut Self) {
        std::mem::swap(&mut self.patch_live, &mut side.patch_live);
        std::mem::swap(&mut self.temp_targets, &mut side.temp_targets);
        std::mem::swap(&mut self.temp_target_changes, &mut side.temp_target_changes);
    }

    /// The part of `input` that is the show's, and the auditions'.
    fn split(&self, input: Input, ws: &Workspace) -> (Input, Input) {
        let side = self.awake();
        match input {
            Input::AuditionStart { cue } => (Input::Tick, Input::Start { cue }),
            Input::AuditionPreview { cue } => (Input::Tick, Input::Preview { cue }),
            // Its voice says whose it is.
            Input::ActionEnded { run, .. }
            | Input::TailBegan { run, .. }
            | Input::TailEnded { run, .. }
            | Input::ActionFailed { run, .. }
            | Input::StartFailed { run, .. }
            | Input::AuditionRefused { run, .. }
            | Input::ActionLength { run, .. }
            | Input::ActionLengthUnknown { run, .. }
            | Input::DevampScheduled { run, .. }
            | Input::DevampIgnored { run, .. }
            | Input::DeviceMoved { run, .. }
            | Input::PlanEdited { run, .. } => {
                if is_audition_run(run) {
                    (Input::Tick, input)
                } else {
                    (input, Input::Tick)
                }
            }
            Input::Each { inputs } => {
                let (mut show, mut auditions) = (Vec::new(), Vec::new());
                for input in inputs {
                    let (ours, theirs) = self.split(input, ws);
                    show.extend(Some(ours).filter(|i| !matches!(i, Input::Tick)));
                    auditions.extend(Some(theirs).filter(|i| !matches!(i, Input::Tick)));
                }
                let each = |inputs: Vec<Input>| match inputs.is_empty() {
                    true => Input::Tick,
                    false => Input::Each { inputs },
                };
                (each(show), each(auditions))
            }
            // The operator's own hand on a cue reaches it wherever it plays.
            Input::Stop { cue, .. }
            | Input::HardStop { cue }
            | Input::Pause { cue }
            | Input::Resume { cue }
            | Input::Reset { cue }
            | Input::PanicCueInBatch { cue }
            | Input::SetLive { cue, .. }
                if side.is_some_and(|a| a.holds(cue, ws)) =>
            {
                (input.clone(), input)
            }
            // Always told: it begins the record of a batch (`batch_panicked`).
            Input::PanicCue { cue } if ws.find_cue(cue).is_some() => (input.clone(), input),
            // For the show alone, whoever asks.
            Input::InShow(_) => (input, Input::Tick),
            // A cue playing in the show is moved there, also while its audition fades out; one that
            // only auditions, in its audition. One at rest is loaded for the show. Its preview is
            // moved wherever it plays.
            Input::Seek { cue, .. } | Input::Scrub { cue, .. } if self.shows_audition(cue) => {
                (Input::Tick, input)
            }
            // A playlist that only auditions is moved on there.
            Input::PlaylistSkip { cue, .. } | Input::PlaylistGo { cue, .. }
                if self.shows_audition(cue) =>
            {
                (Input::Tick, input)
            }
            Input::Seek { cue, .. } if side.is_some_and(|a| a.own_preview(cue)) => {
                (input.clone(), input)
            }
            // What its row shows is moved, and nothing else: what runs in the show, a preview
            // there, or the audition's.
            Input::Scrub { cue, .. }
                if !self.counts(cue, self.state(cue))
                    && !self.own_preview(cue)
                    && side.is_some_and(|a| a.own_preview(cue)) =>
            {
                (Input::Tick, input)
            }
            // The last run of the Fade was an audition (`prepare` forgets one that has run in the
            // show since).
            Input::RevertFade { cue } if side.is_some_and(|a| a.reverts.contains_key(&cue)) => {
                (Input::Tick, input)
            }
            Input::StopPreview { .. }
            | Input::Panic { .. }
            | Input::StopAll
            | Input::HardStopAll
            | Input::PauseAll
            | Input::ResumeAll
            | Input::ResetAll
            | Input::DeviceLost
            | Input::CueLengths { .. }
            | Input::CuePassLengths { .. }
            | Input::SliceProblems { .. }
            | Input::MediaStatus { .. }
            | Input::MediaSound { .. }
            | Input::FontStatus { .. }
            | Input::MidiOutputs { .. }
            | Input::InputStatus { .. }
            | Input::PatchStatus { .. }
            | Input::Availability { .. } => (input.clone(), input),
            // An audition's GO moves the show's playhead; the cue it starts comes back in `begun`.
            Input::AuditionGo { .. }
            | Input::AuditionGoFrom { .. }
            | Input::Tick
            | Input::Go { .. }
            | Input::GoFrom { .. }
            | Input::Start { .. }
            | Input::TriggerReleased { .. }
            // A list's triggers start and stop the show; what they start leaves its audition.
            | Input::EventBegins
            | Input::EventEnds
            | Input::StartList { .. }
            | Input::ListTriggerReleased { .. }
            | Input::Preview { .. }
            | Input::Stop { .. }
            | Input::HardStop { .. }
            | Input::Pause { .. }
            | Input::Resume { .. }
            | Input::Load { .. }
            | Input::Seek { .. }
            | Input::Scrub { .. }
            | Input::PlaylistSkip { .. }
            | Input::PlaylistGo { .. }
            | Input::Reset { .. }
            | Input::PanicCue { .. }
            | Input::PanicCueInBatch { .. }
            | Input::RevertFade { .. }
            | Input::SetLive { .. }
            | Input::PlayheadNext { .. }
            | Input::PlayheadPrevious { .. }
            | Input::PlayheadSequence { .. }
            | Input::SetPlayhead { .. }
            | Input::SetPlayheadByNumber { .. }
            | Input::GoToList { .. } => (input, Input::Tick),
        }
    }

    /// Whether the cue or a cue inside it has anything here to act on.
    fn holds(&self, cue: CueId, ws: &Workspace) -> bool {
        let here = |id: CueId| {
            self.slots.contains_key(&id) || self.tails.values().any(|t| t.cue == id && !t.preview)
        };
        ws.find_cue(cue)
            .is_some_and(|c| here(cue) || descendants(c).into_iter().any(here))
    }

    /// Before a call of the auditions' engine: what it is to know of the show's.
    fn prepare(&mut self, show: &Self, ws: &Workspace, panic: Option<(SampleTime, SampleTime)>) {
        let Some(side) = &mut self.side else { return };
        if !side.awake {
            side.awake = true;
            self.problems = show.problems.for_auditions();
            self.lengths = show.lengths.clone();
            self.pass_lengths = show.pass_lengths.clone();
            self.model_dirty = true;
        }
        side.outputs_now = ws.settings.audition;
        side.in_show = (show.slots.iter())
            .filter(|(_, slot)| matches!(slot, Slot::Active(_)))
            .map(|(cue, _)| *cue)
            .collect();
        side.previewed_in_show = show.own_previews();
        side.started_in_show = show.started.clone();
        // A Fade whose last run was the show's is the show's to revert.
        for fade in &show.faded {
            self.reverts.remove(fade);
        }
        self.armed = show.armed.clone();
        self.armed_lists = show.armed_lists.clone();
        self.take_cart_room(show.audition_cart_room);
        self.config.lookahead = show.config.lookahead;
        // The fade under way before this call, also one that began while nothing auditioned: a
        // second Panic cuts both.
        self.panic = panic;
    }

    /// After a call of the auditions' engine: runs that failed are forgotten, so the cue can be
    /// auditioned again, unless a group around one still goes by how it ended.
    pub(super) fn forget_failed(&mut self, ws: &Workspace) {
        let failed: Vec<CueId> = (self.slots.iter())
            .filter(|(_, slot)| matches!(slot, Slot::Broken(_) | Slot::Lost(_)))
            .map(|(cue, _)| *cue)
            .collect();
        for cue in failed {
            if !self
                .groups_around(ws, cue)
                .into_iter()
                .any(|g| self.busy(g))
            {
                self.slots.remove(&cue);
            }
        }
    }

    fn sleep_if_idle(&mut self) {
        let idle = self.slots.is_empty()
            && self.previews.is_empty()
            && self.group_previews.is_empty()
            && self.panicked_previews.is_empty()
            && self.tails.is_empty()
            && !self.short
            && self.todo.is_none()
            && self.side.as_ref().is_none_or(|s| s.asks.is_empty());
        if !idle {
            return;
        }
        // What outlives an audition stays: the ids, the random groups' cycles and the groups
        // whose continue the playhead has passed.
        self.side = Some(Side::default());
        self.problems = Problems::default();
        self.lengths.clear();
        self.pass_lengths.clear();
        self.reverts.clear();
        self.played.clear();
        self.batch_panicked.clear();
        self.ducks.clear();
        self.duck_order.clear();
        self.duck_live = false;
    }

    /// Whether a group's audition fires, or has fired, the group's continue (as
    /// `CueEngine::continued` for the show).
    pub(super) fn audition_continues(&self, group: CueId) -> bool {
        (self.auditions.as_deref()).is_some_and(|a| a.busy(group) || a.continued.contains(&group))
    }

    // ----- in the auditions' engine -----

    /// Where `cue`'s run plays, and so what it starts.
    pub(super) fn route_of(&self, cue: CueId) -> Route {
        match &self.side {
            None => Route::Show,
            Some(side) => Route::Audition(side.routes.get(&cue).copied().unwrap_or(NOWHERE)),
        }
    }

    /// Where a new audition goes: the workspace's outputs as they are now.
    pub(super) fn new_route(&self) -> Route {
        match &self.side {
            None => Route::Show,
            Some(side) => Route::Audition(side.outputs_now),
        }
    }

    /// Notes where a new run of `cue` plays, and says so: one whose voice is loaded already keeps
    /// the outputs it was loaded for.
    pub(super) fn take_route(&mut self, cue: CueId, voice: Voice, route: Route) -> Route {
        let (Some(side), Route::Audition(outputs)) = (&mut self.side, route) else {
            return route;
        };
        if voice == Voice::Loaded
            && let Some(loaded) = side.routes.get(&cue)
        {
            return Route::Audition(*loaded);
        }
        side.routes.insert(cue, outputs);
        route
    }

    fn outputs_of(&self, cue: CueId, run: RunId) -> AuditionOutputs {
        let routes = |s: &Side| {
            let of = if run.0 >= PREVIEW_RUN_BASE {
                &s.preview_routes
            } else {
                &s.routes
            };
            of.get(&cue).copied()
        };
        self.side.as_ref().and_then(routes).unwrap_or(NOWHERE)
    }

    /// Whether this engine may start or load `cue` on `route`. Each takes only its own; an
    /// audition does not touch a cue playing in the show.
    pub(super) fn takes(&self, cue: CueId, route: Route, cx: &mut Ctx) -> bool {
        if self.plays_in_show(cue) {
            cx.warn(EngineWarning::AuditionInShow { cue, by: None });
            return false;
        }
        self.side.is_some() == matches!(route, Route::Audition(_))
    }

    /// For the auditions' engine: whether the cue has a run in the show.
    pub(super) fn plays_in_show(&self, cue: CueId) -> bool {
        (self.side.as_ref()).is_some_and(|s| s.in_show.contains(&cue))
    }

    /// The refusal of a cue that [`Self::refuses`] on `route`.
    pub(super) fn warn_refused(&self, cue: CueId, route: Route, cx: &mut Ctx) {
        let output = match route {
            Route::Audition(outputs) => self.output_problem(cue, &outputs),
            Route::Show => None,
        };
        cx.warn(match output {
            Some(problem) => EngineWarning::AuditionOutputUnusable { cue, problem },
            None => EngineWarning::CueBroken { cue },
        });
    }

    /// The binary does not carry out run `run` of an audition: it is skipped, or ended if `why` is
    /// the graphics card, told as `why`.
    pub(super) fn audition_refused(
        &mut self,
        cue: CueId,
        run: RunId,
        why: AuditionLimit,
        cx: &mut Ctx,
    ) {
        if self.side.is_none() {
            return;
        }
        let from = cx.out.len();
        // One that is over for the show ends as on a lost device: nothing moves on from it.
        let (reason, unplayed) = match why {
            AuditionLimit::Window | AuditionLimit::Room => (BrokenReason::VoiceRejected, true),
            AuditionLimit::Card => (BrokenReason::DeviceLost, false),
        };
        self.action_failed(cue, run, reason, unplayed, cx);
        for action in cx.out.iter_mut().skip(from) {
            if let Action::Warning(warning) = action
                && matches!(warning, EngineWarning::AuditionFailed { cue: of, .. }
                    | EngineWarning::PreviewFailed { cue: of, .. } if *of == cue)
            {
                *warning = EngineWarning::AuditionRefused { cue, why };
            }
        }
        if why == AuditionLimit::Card {
            self.end_fades_of(cue, cx);
        }
    }

    /// The Fades under way of `cue`, whose audition is over, and of nothing that still plays end
    /// with it.
    fn end_fades_of(&mut self, cue: CueId, cx: &mut Ctx) {
        let plays = |&(target, seq): &(CueId, u64)| {
            matches!(self.slots.get(&target), Some(Slot::Active(run))
                if run.seq == seq && !run.is_broken())
        };
        let over: Vec<CueId> = (self.slots.iter())
            .filter(|(_, slot)| match slot {
                Slot::Active(run) => run.fade.as_ref().is_some_and(|fade| {
                    fade.targets.iter().any(|(target, _)| *target == cue)
                        && !fade.targets.iter().any(plays)
                }),
                _ => false,
            })
            .map(|(fade, _)| *fade)
            .collect();
        for fade in over {
            self.stop_one(fade, StopHow::Cut, cx);
        }
    }

    /// Whether auditioned cue `by`, aimed at `target`, is to do nothing because the target plays
    /// in the show. A group that does not play there itself but holds cues that do is acted on: only
    /// what auditions of it is found.
    pub(super) fn leaves_show_alone(&mut self, by: &Cue, target: CueId, cx: &mut Ctx) -> bool {
        match by.kind {
            // They act on the list, not on what plays; a Start says so of each cue it passes over.
            CueKind::Start { .. }
            | CueKind::GoTo { .. }
            | CueKind::Arm { .. }
            | CueKind::Disarm { .. }
            | CueKind::Target { .. } => false,
            _ => {
                let warned = (self.cue_in(cx.ws, target))
                    .is_some_and(|target| self.warn_in_show(by.id, target, cx));
                warned && self.plays_in_show(target)
            }
        }
    }

    /// Says that auditioned cue `by` leaves `target`, or a cue inside it, playing in the show.
    /// Returns whether it did.
    pub(super) fn warn_in_show(&mut self, by: CueId, target: &Cue, cx: &mut Ctx) -> bool {
        if self.side.is_none() {
            return false;
        }
        let playing = self.first_in_show(target.id, |e| {
            std::iter::once(target.id)
                .chain(descendants(target))
                .find(|id| e.plays_in_show(*id))
        });
        if let Some(cue) = playing {
            let by = Some(by);
            cx.warn(EngineWarning::AuditionInShow { cue, by });
        }
        playing.is_some()
    }

    /// Auditioned cue `by` stops or ducks the others in `scope`: says so if one of them plays in
    /// the show, where it goes on as it is.
    pub(super) fn warn_others_in_show(&self, by: CueId, scope: OthersScope, cx: &mut Ctx) {
        let Some(side) = self.side.as_ref().filter(|s| !s.in_show.is_empty()) else {
            return;
        };
        let ws = cx.ws;
        let Some((list, around)) = self.place_of(ws, by) else {
            return;
        };
        let mine: BTreeSet<CueId> = self.inside(by, cx).into_iter().collect();
        let other = side.in_show.iter().copied().find(|id| {
            *id != by
                && !around.contains(id)
                && !mine.contains(id)
                && self.place_of(ws, *id).is_some_and(|(of, groups)| {
                    in_scope(scope, of == list, around.first().copied(), &groups)
                })
        });
        if let Some(cue) = other {
            let by = Some(by);
            cx.warn(EngineWarning::AuditionInShow { cue, by });
        }
    }

    /// The cues the show has started since the last call leave their auditions, fading out over
    /// 50 ms if they sound (as a stopped preview does); a paused, waiting or loaded one goes at
    /// once. Children go before their groups.
    pub(super) fn yield_to_show(&mut self, cx: &mut Ctx) {
        let Some(side) = &mut self.side else { return };
        let mut started = std::mem::take(&mut side.started_in_show);
        started.retain(|cue| self.slots.contains_key(cue));
        let how = StopHow::Fade(FadeSpec {
            duration: PREVIEW_STOP_FADE_SECONDS,
            curve: FadeCurve::Linear,
        });
        for cue in started {
            let inside = self.inside(cue, cx);
            self.with_ducks_held(cx, |e, cx| {
                for id in inside.into_iter().rev().chain(std::iter::once(cue)) {
                    // One on its way out keeps its fade; a second stop would cut it.
                    let leaving = match e.slots.get(&id) {
                        Some(Slot::Active(run)) => {
                            run.stop_end.is_some() || run.is_group_stopping() || run.panicked
                        }
                        Some(_) => false,
                        None => true,
                    };
                    if !leaving {
                        e.stop_one(id, how, cx);
                    }
                }
            });
        }
        self.drain(cx);
    }

    // ----- what the binary is told -----

    /// The actions of both engines as one call's; `before`: the cues that auditioned before it. What
    /// the show does is told as if nothing auditioned: only a preview or a tail of a cue is one for
    /// both. An audition's voices come in [`Action::Audition`] and its states in
    /// [`Action::AuditionStateChanged`], so neither can be taken for the show's; the rest of what the
    /// auditions' engine says of the cues (their problems, colours and marks) is the show's to say.
    fn merge(
        &self,
        before: &BTreeSet<CueId>,
        shown: Vec<Action>,
        heard: Vec<Action>,
        now: SampleTime,
    ) -> Vec<Action> {
        let Some(side) = self.auditions.as_deref() else {
            return shown;
        };
        let mut out = Vec::with_capacity(shown.len().saturating_add(heard.len()));
        // One engine's preview of a cue is over and the other's still shows: nothing is told while that
        // one plays, and that it fades out when only a panic's fade is left of it.
        let left =
            |cue, at| (!self.is_previewing(cue)).then_some(Action::PreviewFading { cue, at });
        out.extend(shown.into_iter().filter_map(|action| match action {
            Action::PreviewChanged {
                cue,
                active: false,
                at,
            } if side.shows_preview(cue) => left(cue, at),
            Action::TailChanged { cue, .. } if side.own_tailing(cue) => None,
            _ => Some(action),
        }));
        let auditioning = side.own_auditioning();
        let changed = |cues: Vec<CueId>, active| {
            (cues.into_iter()).map(move |cue| Action::AuditionChanged {
                cue,
                active,
                at: now,
            })
        };
        // The mark comes before the first state it is about, and goes after the last.
        let began = (auditioning.difference(before).copied()).collect();
        let ended = (before.difference(&auditioning).copied()).collect();
        out.extend(changed(began, true));
        for action in heard {
            match action {
                Action::StateChanged { cue, state, at } => {
                    out.push(Action::AuditionStateChanged { cue, state, at });
                }
                Action::PreviewChanged {
                    cue,
                    active: false,
                    at,
                } if self.shows_preview(cue) => out.extend(left(cue, at)),
                Action::TailChanged { cue, .. } if self.own_tailing(cue) => {}
                Action::LoadVoice { cue, run, .. }
                | Action::LoadVoiceAt { cue, run, .. }
                | Action::SeekVoice { cue, run, .. }
                | Action::RelocateVoice { cue, run, .. }
                | Action::SetSpeed { cue, run, .. }
                | Action::UnloadVoice { cue, run }
                | Action::StartVoice { cue, run, .. }
                | Action::StopVoice { cue, run, .. }
                | Action::PauseVoice { cue, run, .. }
                | Action::ResumeVoice { cue, run, .. }
                | Action::Ramp { cue, run, .. }
                | Action::Picture { cue, run, .. }
                | Action::DuckVoice { cue, run, .. }
                | Action::CrossVoice { cue, run, .. }
                | Action::SetEffects { cue, run, .. }
                | Action::SwitchEffect { cue, run, .. }
                | Action::DevampVoice { cue, run, .. }
                | Action::PreviewStart { cue, run, .. }
                | Action::PreviewStop { cue, run, .. } => out.push(Action::Audition {
                    outputs: side.outputs_of(cue, run),
                    action: Box::new(action),
                }),
                // Sent as redirected already (`Route::send`); what else an audition does to the
                // show it was told to.
                Action::SendNetwork { .. }
                | Action::SendMidi { .. }
                | Action::PatchRamp { .. }
                | Action::SetArmed { .. }
                | Action::SetListArmed { .. }
                | Action::PreviewChanged { .. }
                | Action::PreviewFading { .. }
                | Action::TailChanged { .. }
                | Action::CrossfadeChanged { .. }
                | Action::Went { .. }
                | Action::Warning(_) => out.push(action),
                Action::PlayheadChanged { .. }
                | Action::GoIgnored { .. }
                | Action::GoProtection { .. }
                | Action::ProblemsChanged { .. }
                | Action::GroupWarningChanged { .. }
                | Action::PlayedChanged { .. }
                | Action::PlaylistNextChanged { .. }
                | Action::Audition { .. }
                | Action::AuditionStateChanged { .. }
                | Action::AuditionChanged { .. } => {}
            }
        }
        out.extend(changed(ended, false));
        out
    }
}
