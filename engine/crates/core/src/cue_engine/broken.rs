// SPDX-License-Identifier: GPL-3.0-or-later

//! Static broken-cue detection (CUE-06, NFR-07): problems that keep a cue from running, found
//! before it is triggered. Core does no I/O, so media and device availability come from the
//! binary as inputs; target and reference problems come from the model.
//!
//! Incremental, so a show of thousands of cues costs nothing per tick and an edit costs what the
//! edit touched: the model's part (targets, patches, media references) is brought up to date
//! only when the binary signals a model change. [`CueEngine::model_changed_cues`] names the
//! cues the edit touched (its [`Footprint`]) and only those, plus the cues whose problems
//! depend on them, are recomputed; [`CueEngine::model_changed`] rebuilds everything (a newly
//! opened workspace, a change with no footprint) and is the reference the incremental path must
//! equal. A status input recomputes only the cues on that media file or patch (indexes below).
//!
//! Dependencies between cues: a cue's problems come from its
//! own content, from the existence and kind of its target (a fade, stop, devamp, ... names
//! another cue; `can_target` reads the target's kind and a group's mode; it may be a list, and an
//! edit of the lists rebuilds everything), and from the patch
//! and the network patches (id, host and port: cue facts depend on them). So an edit refreshes, besides the cues it touched and the cues it
//! added (with a group's descendants), every cue that targets a touched, added or removed cue
//! (`by_target`); an edit that changes the patches or network patches (any difference) rebuilds everything.
//! A cue's place counts too: right inside a Timeline group its continue is a problem, so a group
//! that becomes one, or is one no more, refreshes the cues in it that continue. Group warnings
//! (`below`) are recounted for the groups around every cue that was added, removed, moved or
//! changed whether it is shown with problems.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::audition::{
    AuditionOutput, AuditionOutputs, AuditionPatchCues, AuditionRow, AuditionVideo,
};
use crate::changes::Footprint;
use crate::cue::{ContinueMode, Cue, CueKind, GroupMode, MediaRef, PlayCount, TargetType};
use crate::cue_index::{CueContainer, CueIndex, IndexChange, IndexDelta};
use crate::effects::Medium;
use crate::mic::InputResolution;
use crate::midi::MidiPatch;
use crate::model::{
    CueId, EffectId, InputPatchId, MidiPatchId, NetworkPatch, NetworkPatchId, PatchId, StageId,
    Target, Workspace,
};
use crate::network::{HostKind, check_endpoint};
use crate::network_text::NetworkMessageType;
use crate::settings::PatchResolution;
use crate::validate::{Retarget, can_target, retarget_problem};

use super::audition::Route;
use super::run::{Lost, Slot};
use super::types::{Action, BrokenReason, CueProblem, MediaStatus, SliceProblem};
use super::{Ctx, CueEngine};

/// Shown for a cue whose problems were fixed while the run it was started broken with is still
/// pending: it reports `broken` until that run ends, and the UI needs a reason. Shown alone, also
/// when a problem that lets the cue play is left: this run plays nothing.
const STARTED_BROKEN: &[CueProblem] = &[CueProblem::StartedBroken];

/// What the model says about one cue that can have problems.
#[derive(Clone, Debug, Default, PartialEq)]
struct Facts {
    /// Target problems (at most one).
    target: Option<CueProblem>,
    /// A Target cue's new-target problem (at most one).
    new_target: Option<CueProblem>,
    /// Audio cues: the media reference and patch, and whether the patch exists.
    audio: Option<AudioFacts>,
    /// Network cues: what is wrong with the destination and the message.
    network: Option<NetworkFacts>,
    /// MIDI cues: what is wrong with the patch and the message, and the device it sends to.
    midi: Option<MidiFacts>,
    /// Video cues: the media reference and stage, and whether the stage exists.
    video: Option<VideoFacts>,
    /// Text cues: the stage, the font and whether the picture's size is invalid.
    text: Option<TextFacts>,
    /// Timecode cues: the patch, whether it exists, and what is wrong with the channel.
    timecode: Option<TimecodeFacts>,
    /// Mic cues: the input patch and output patch, and what the model alone shows.
    mic: Option<MicFacts>,
    /// Fade and Reset cues aimed at an output patch: the patch, whether it exists, and whether
    /// the cue needs it to play (a Fade does; a Reset only puts back saved levels).
    patch_target: Option<PatchTargetFacts>,
    /// Fade cues: the fade sets no level, so there is nothing to fade (QLab F4).
    nothing_to_fade: bool,
    /// Fade cues: the first ticked effect its target, which could have it, does not have.
    effect_missing: Option<(Medium, EffectId)>,
    /// Fade cues in Path mode whose path has fewer than two points.
    path_too_short: bool,
    /// The cue is set to continue and lies right inside a Timeline group.
    continue_in_timeline: bool,
    /// The cue lies right inside a playlist with a crossfade: the time of it, seconds.
    crossfade: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
struct PatchTargetFacts {
    patch: PatchId,
    exists: bool,
    plays: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct NetworkFacts {
    /// Problems the model alone shows: a missing patch, an address that cannot be used, a
    /// malformed message. Whether anyone is at the destination is never a problem (QLab 5).
    fixed: Vec<CueProblem>,
}

#[derive(Clone, Debug, PartialEq)]
struct MidiFacts {
    /// Problems the model alone shows: no patch, a patch not in the workspace or with no
    /// device, a SysEx that cannot be sent.
    fixed: Vec<CueProblem>,
    /// The patch and the device it names, judged against the devices present.
    device: Option<(MidiPatchId, String)>,
}

#[derive(Clone, Debug, PartialEq)]
struct VideoFacts {
    media: Option<MediaRef>,
    stage: Option<StageId>,
    stage_exists: bool,
    /// Its sound's patch, and whether that patch exists (judged only while its file has sound).
    patch: Option<PatchId>,
    patch_exists: bool,
    /// What the cue's slice plan is built from, as of the model.
    plan: Option<PlanKey>,
}

#[derive(Clone, Debug, PartialEq)]
struct TimecodeFacts {
    patch: PatchId,
    patch_exists: bool,
    /// The output chosen (0: none).
    output: u16,
    /// No output chosen, or one the patch does not have.
    channel: Option<CueProblem>,
}

#[derive(Clone, Debug, PartialEq)]
struct MicFacts {
    /// Problems the model alone shows: no input patch or one not in the workspace, no output
    /// patch or one not in the workspace.
    fixed: Vec<CueProblem>,
    /// Its input patch, while it exists, with the highest input channel it takes (1-based).
    input: Option<(InputPatchId, u16)>,
    /// Its output patch, while it exists.
    patch: Option<PatchId>,
}

#[derive(Clone, Debug, PartialEq)]
struct TextFacts {
    stage: Option<StageId>,
    stage_exists: bool,
    /// Its own font, then each styled part's.
    fonts: Vec<String>,
    invalid_size: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct AudioFacts {
    media: Option<MediaRef>,
    patch: PatchId,
    patch_exists: bool,
    /// What the cue's slice plan is built from, as of the model.
    plan: PlanKey,
}

/// What an Audio or Video cue's slice plan is built from (its file, trims, markers and play counts;
/// times by their bits). A slice report holds for the cue only while this is unchanged: an edit
/// of any of them makes the report unknown (assumed playable, like an unreported file) until the
/// binary checks the new plan, so a fix is never refused for the old report.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PlanKey {
    media: Option<MediaRef>,
    start: u64,
    end: Option<u64>,
    marks: Vec<(u64, PlayCount)>,
    last: PlayCount,
    rate: u64,
}

impl PlanKey {
    fn of(kind: &CueKind) -> Option<Self> {
        let (media, start_time, end_time, slices, last_slice_play_count, rate) = match kind {
            CueKind::Audio {
                media,
                start_time,
                end_time,
                slices,
                last_slice_play_count,
                rate,
                ..
            } => (
                media,
                start_time,
                end_time,
                slices,
                last_slice_play_count,
                rate,
            ),
            CueKind::Video { media, timing, .. } => (
                media,
                &timing.start_time,
                &timing.end_time,
                &timing.slices,
                &timing.last_slice_play_count,
                &timing.rate,
            ),
            _ => return None,
        };
        Some(Self {
            media: media.clone(),
            start: start_time.to_bits(),
            end: end_time.map(f64::to_bits),
            marks: slices
                .iter()
                .map(|m| (m.time.to_bits(), m.play_count))
                .collect(),
            last: *last_slice_play_count,
            rate: rate.to_bits(),
        })
    }
}

/// The model's part of every cue's problems, with the indexes a status input needs.
#[derive(Clone, Debug, Default, PartialEq)]
struct ModelFacts {
    /// Every cue's place: its group (for the groups' warnings), its rank (the pre-show list's
    /// order) and whether it is in the workspace.
    tree: CueIndex,
    /// The Timeline groups: a cue right inside one is marked when it is set to continue. Kept so
    /// that only an edit that makes a group one, or ends that, looks at the cues inside it.
    timelines: HashSet<CueId>,
    /// The playlists with a crossfade on, with its time (the bits of its seconds): a change of
    /// it looks at the cues right inside, as a group becoming a Timeline group does.
    crossfades: HashMap<CueId, u64>,
    facts: BTreeMap<CueId, Facts>,
    by_media: HashMap<String, BTreeSet<CueId>>,
    by_patch: HashMap<PatchId, BTreeSet<CueId>>,
    /// The cues that name a cue as their target or new target, by that cue; and the reverse.
    /// Empty sets are removed, so a rebuilt model equals an incrementally kept one.
    by_target: HashMap<CueId, BTreeSet<CueId>>,
    target_of: HashMap<CueId, Refs>,
    /// The patch ids and output counts `facts` were computed against (a change rebuilds
    /// everything).
    patch_ids: Vec<(PatchId, usize)>,
    /// The network patches `facts` were computed against (any change rebuilds everything).
    network_patches: Vec<NetworkPatch>,
    /// The MIDI patches `facts` were computed against (any change rebuilds everything).
    midi_patches: Vec<MidiPatch>,
    /// The stage ids `facts` were computed against (a change rebuilds everything).
    stage_ids: Vec<StageId>,
    /// The input patch ids `facts` were computed against (a change rebuilds everything).
    input_patch_ids: Vec<InputPatchId>,
}

/// What the model changed since the problems were last brought up to date.
#[derive(Clone, Debug, Default)]
enum Pending {
    /// Nothing.
    Clean,
    /// Everything (the engine is new, or a change had no footprint).
    #[default]
    All,
    /// These cues; `structural` is the part of `touched` that was added, removed or moved.
    Cues {
        touched: BTreeSet<CueId>,
        structural: BTreeSet<CueId>,
        /// The part of `structural` that was added (the top of each added subtree).
        added: BTreeSet<CueId>,
    },
}

/// Static problems of the workspace's cues and what they are computed from.
#[derive(Clone, Debug)]
pub(super) struct Problems {
    /// What changed in the model since the problems were last brought up to date.
    pending: Pending,
    model: ModelFacts,
    media: BTreeMap<String, MediaStatus>,
    patches: BTreeMap<PatchId, PatchResolution>,
    /// Video cues' files the binary reported to have sound (`Input::MediaSound`).
    sound: BTreeSet<String>,
    /// The fonts the stage host reported missing (`Input::FontStatus`).
    missing_fonts: BTreeSet<String>,
    /// The MIDI output devices present (`Input::MidiOutputs`); `None` until the first report,
    /// while every device is taken as there.
    midi_outputs: Option<BTreeSet<String>>,
    /// What each audio input patch reads now (`Input::InputStatus`); a patch not reported is
    /// taken as readable.
    inputs: BTreeMap<InputPatchId, InputResolution>,
    /// Audio and Video cues whose slices the binary reported unplayable, with why (`Input::SliceProblems`),
    /// and the plan inputs the cue had when it was reported ([`PlanKey`]): the report counts
    /// only while the cue still has them. Kept by cue id as reported, like `media`: the binary
    /// tells `None` for a cue it stops tracking (gone, another file, not probed).
    slices: BTreeMap<CueId, (SliceProblem, PlanKey)>,
    /// Every cue that has problems, with them.
    current: BTreeMap<CueId, Vec<CueProblem>>,
    /// Cues shown with [`CueProblem::StartedBroken`].
    started_broken: BTreeSet<CueId>,
    /// Groups with a descendant shown with problems, and how many (QLab 5: a broken child puts
    /// a warning on its group). Kept up to date cue by cue; recounted when the model is rebuilt.
    below: BTreeMap<CueId, usize>,
    /// `below` is being recounted: changes cue by cue are not applied meanwhile, but the cues
    /// that started or stopped being shown are noted in `flips`.
    recounting: bool,
    flips: Vec<CueId>,
    /// Cues whose problems were computed, since the engine was made (a cost measure).
    checks: u64,
    /// Calls that found the model changed without `model_changed` (every build; see
    /// `unsignalled_model_changes`).
    unsignalled: u64,
    /// The auditions' ([`Self::for_auditions`]).
    auditions: bool,
}

impl Default for Problems {
    fn default() -> Self {
        Self {
            pending: Pending::All,
            model: ModelFacts::default(),
            media: BTreeMap::new(),
            patches: BTreeMap::new(),
            sound: BTreeSet::new(),
            missing_fonts: BTreeSet::new(),
            midi_outputs: None,
            inputs: BTreeMap::new(),
            slices: BTreeMap::new(),
            current: BTreeMap::new(),
            started_broken: BTreeSet::new(),
            below: BTreeMap::new(),
            recounting: false,
            flips: Vec::new(),
            checks: 0,
            unsignalled: 0,
            auditions: false,
        }
    }
}

impl Problems {
    /// Where every cue is, as of the last time the problems were brought up to date: in step
    /// with the workspace after the start of a call that follows edits.
    pub(super) fn tree(&self) -> &CueIndex {
        &self.model.tree
    }

    /// The same, for the auditions: without the problems of the outputs the cues have in the
    /// show, which an audition is judged for on its own ([`CueEngine::output_problem`]).
    pub(super) fn for_auditions(&self) -> Self {
        let mut own = Self {
            auditions: true,
            started_broken: BTreeSet::new(),
            below: BTreeMap::new(),
            ..self.clone()
        };
        own.current.retain(|_, problems| {
            problems.retain(|p| !is_output(p));
            !problems.is_empty()
        });
        own
    }

    /// The cues shown with problems, each once, in no order.
    fn shown(&self) -> impl Iterator<Item = CueId> + '_ {
        let started = self.started_broken.iter();
        (self.current.keys())
            .chain(started.filter(|cue| !self.current.contains_key(cue)))
            .copied()
    }

    /// Whether `cue` has a problem that keeps it from starting.
    fn stops(&self, cue: CueId) -> bool {
        (self.current.get(&cue)).is_some_and(|found| found.iter().any(|p| !p.lets_play()))
    }

    /// Why nothing can be heard through `patch` now.
    fn patch_problem(&self, patch: PatchId) -> Option<CueProblem> {
        if !self.model.patch_ids.iter().any(|(id, _)| *id == patch) {
            return Some(CueProblem::PatchMissing { patch });
        }
        shown(self.patches.get(&patch)).map(|resolution| CueProblem::DeviceUnavailable {
            patch,
            resolution: resolution.clone(),
        })
    }

    /// Whether the MIDI device `patch` names is away.
    fn midi_device_problem(&self, patch: MidiPatchId, device: &str) -> Option<CueProblem> {
        (self.midi_outputs.as_ref())
            .is_some_and(|present| !present.contains(device))
            .then(|| CueProblem::MidiDeviceMissing {
                patch,
                device: Some(device.to_owned()),
            })
    }
}

/// The problems of where a cue's sound goes.
fn is_sound_output(problem: &CueProblem) -> bool {
    matches!(
        problem,
        CueProblem::NoPatch
            | CueProblem::PatchMissing { .. }
            | CueProblem::DeviceUnavailable { .. }
            | CueProblem::NoChannel
            | CueProblem::ChannelMissing { .. }
    )
}

fn is_network_output(problem: &CueProblem) -> bool {
    matches!(
        problem,
        CueProblem::NetworkPatchMissing { .. } | CueProblem::NetworkHostInvalid { .. }
    )
}

fn is_midi_output(problem: &CueProblem) -> bool {
    matches!(
        problem,
        CueProblem::MidiPatchUnset
            | CueProblem::MidiPatchMissing { .. }
            | CueProblem::MidiDeviceMissing { .. }
    )
}

fn is_stage(problem: &CueProblem) -> bool {
    matches!(
        problem,
        CueProblem::NoStage | CueProblem::StageMissing { .. }
    )
}

fn is_output(problem: &CueProblem) -> bool {
    is_sound_output(problem)
        || is_network_output(problem)
        || is_midi_output(problem)
        || is_stage(problem)
}

impl CueEngine {
    /// How many times a cue's problems have been computed since the engine was made. A status
    /// input costs one per cue on that media file or patch; a call with nothing new costs none.
    pub fn problem_checks(&self) -> u64 {
        self.problems.checks
    }

    /// Times a model change was found that `model_changed` did not signal, i.e. a binary (or
    /// test) that broke the contract. Every build checks the workspace's outline on every call
    /// (`shape.rs`: then the change is followed) and a cue about to be refused for its problems
    /// (then its problems are rebuilt); with the edit cross-check on (debug builds,
    /// [`Self::set_edit_cross_check`]) any other change is counted too, and left as it is. The
    /// binary should log any increase.
    pub fn unsignalled_model_changes(&self) -> u64 {
        self.problems.unsignalled
    }

    /// The cues touched by edits not yet followed; `None` when everything is to be looked at
    /// again (a change with no footprint, or the engine is new).
    pub(super) fn pending_cues(&self) -> Option<Vec<CueId>> {
        match &self.problems.pending {
            Pending::Clean => Some(Vec::new()),
            Pending::All => None,
            Pending::Cues { touched, .. } => Some(touched.iter().copied().collect()),
        }
    }

    /// The model's part of the problems is out of date: rebuild it on the next call.
    pub(super) fn mark_problems_dirty(&mut self) {
        self.problems.pending = Pending::All;
    }

    /// The model changed in the cues of `footprint` only: bring the problems up to date for
    /// those (and what depends on them) on the next call. Added to what is already pending; a
    /// pending full rebuild stays one.
    pub(super) fn mark_problems_changed(&mut self, footprint: &Footprint) {
        let pending = &mut self.problems.pending;
        let (touched, structural, added) = match pending {
            Pending::All => return,
            Pending::Clean => {
                *pending = Pending::Cues {
                    touched: BTreeSet::new(),
                    structural: BTreeSet::new(),
                    added: BTreeSet::new(),
                };
                let Pending::Cues {
                    touched,
                    structural,
                    added,
                } = pending
                else {
                    return;
                };
                (touched, structural, added)
            }
            Pending::Cues {
                touched,
                structural,
                added,
            } => (touched, structural, added),
        };
        added.extend(footprint.added.iter().copied());
        let moved = footprint
            .added
            .iter()
            .chain(&footprint.removed)
            .chain(&footprint.moved);
        structural.extend(moved.copied());
        touched.extend(structural.iter().copied());
        touched.extend(footprint.edited.iter().copied());
    }

    /// Counts a model change that was not signalled (see `unsignalled_model_changes`).
    pub(super) fn note_unsignalled(&mut self) {
        self.problems.unsignalled = self.problems.unsignalled.saturating_add(1);
    }

    /// Whether the problems, and the tree of the cues, have followed the last edit.
    pub(super) fn problems_followed(&self) -> bool {
        matches!(self.problems.pending, Pending::Clean)
    }

    /// Every cue's place, as of the last edit followed.
    pub(super) fn cue_tree(&self) -> &CueIndex {
        &self.problems.model.tree
    }

    /// The cue's static problems (CUE-06); empty when it has none.
    pub fn problems(&self, cue: CueId) -> &[CueProblem] {
        if self.problems.started_broken.contains(&cue) {
            return STARTED_BROKEN;
        }
        self.problems.current.get(&cue).map_or(&[], Vec::as_slice)
    }

    /// Every cue shown with static problems and its problems, in workspace order (lists in
    /// order, cues depth-first): what the pre-show check lists (NFR-07). Runtime breaks are in
    /// `broken_reason`.
    pub fn broken_cues(&self) -> Vec<(CueId, &[CueProblem])> {
        let mut out: Vec<(CueId, &[CueProblem])> = self
            .problems
            .shown()
            .map(|id| (id, self.problems(id)))
            .collect();
        self.in_workspace_order(&mut out, |(id, _)| *id);
        out
    }

    /// The cues of [`Self::broken_cues`], in no order.
    pub(super) fn cues_with_problems(&self) -> impl Iterator<Item = CueId> + '_ {
        self.problems.shown()
    }

    /// Sorts `cues` as the workspace has them. Ranking every cue of the show is left out where there
    /// is nothing to sort: each snapshot asks, and most shows have no problem.
    fn in_workspace_order<T>(&self, cues: &mut [T], id: impl Fn(&T) -> CueId) {
        if cues.len() > 1 {
            let rank = self.problems.model.tree.ranks();
            cues.sort_by_key(|c| (rank.get(&id(c)).copied().unwrap_or(usize::MAX), id(c)));
        }
    }

    /// The cues that name `patch` for their sound (Audio cues, and Video cues whatever their
    /// file holds), as of the last call: what the binary asks before it calls a patch's own
    /// trouble a problem of the show.
    pub fn cues_on_patch(&self, patch: PatchId) -> impl Iterator<Item = CueId> + '_ {
        self.problems
            .model
            .by_patch
            .get(&patch)
            .into_iter()
            .flatten()
            .copied()
    }

    /// Whether a cue inside the group, at any depth, is shown with static problems (CUE-06). As
    /// in QLab 5 the group then shows as broken too (its state is `broken` while it has no
    /// runtime), but it has no problem of its own: it still starts, and its broken children are
    /// skipped as usual. `Action::GroupWarningChanged` reports each change. False for a cue that
    /// is not a group.
    pub fn has_broken_descendant(&self, cue: CueId) -> bool {
        self.problems.below.contains_key(&cue)
    }

    /// Every group with a descendant shown with problems ([`Self::has_broken_descendant`]), in
    /// workspace order.
    pub fn groups_with_problems(&self) -> Vec<CueId> {
        let mut out = self.problems_below();
        self.in_workspace_order(&mut out, |id| *id);
        out
    }

    /// [`Self::groups_with_problems`], in id order.
    pub(super) fn problems_below(&self) -> Vec<CueId> {
        self.problems.below.keys().copied().collect()
    }

    /// Whether the patch of an audio cue (or of a Video cue whose file has sound) exists and
    /// was last reported `Mapped`: a `device_lost` break clears then. An unreported patch does
    /// not count, so a break the binary reports without any patch status stays until a reset.
    pub(super) fn device_back(&self, cue: CueId) -> bool {
        let p = &self.problems;
        let patch = p.model.facts.get(&cue).and_then(|f| {
            let audio = f.audio.as_ref().filter(|a| a.patch_exists).map(|a| a.patch);
            let video = f.video.as_ref().filter(|v| v.patch_exists);
            let timecode = (f.timecode.as_ref())
                .filter(|t| t.patch_exists)
                .map(|t| t.patch);
            let mic = f.mic.as_ref().and_then(|m| m.patch);
            audio.or(video.and_then(|v| v.patch)).or(timecode).or(mic)
        });
        // A Mic cue needs its input back too: reported readable again.
        let input = p
            .model
            .facts
            .get(&cue)
            .and_then(|f| f.mic.as_ref())
            .is_none_or(|m| {
                m.input.is_some_and(|(input, _)| {
                    matches!(
                        p.inputs.get(&input),
                        Some(InputResolution::Available { .. })
                    )
                })
            });
        input
            && patch.is_some_and(|patch| {
                matches!(p.patches.get(&patch), Some(PatchResolution::Mapped { .. }))
            })
    }

    /// The device outputs `patch`'s cue outputs are mapped to, as last reported (`None`: not
    /// mapped, or not reported).
    pub(super) fn mapped_channels(&self, patch: PatchId) -> Option<&[u32]> {
        match self.problems.patches.get(&patch)? {
            PatchResolution::Mapped { channels, .. } => Some(channels.as_slice()),
            _ => None,
        }
    }

    /// Whether `cue` is a Video cue whose file the binary reported to have sound.
    fn video_sounds(&self, cue: CueId) -> bool {
        let p = &self.problems;
        (p.model.facts.get(&cue))
            .and_then(|f| f.video.as_ref())
            .and_then(|v| v.media.as_ref())
            .is_some_and(|m| p.sound.contains(m.as_str()))
    }

    /// Whether a mark a lost device left on `cue` may clear for a start: its device is back, or
    /// it plays on no device (a group: its children refuse a start on their own).
    pub(super) fn lost_may_clear(&self, cue: CueId) -> bool {
        let audio = self
            .problems
            .model
            .facts
            .get(&cue)
            .is_some_and(|f| f.audio.is_some() || f.mic.is_some());
        !(audio || self.video_sounds(cue)) || self.device_back(cue)
    }

    /// Whether the cue is shown with static problems of its own: it reports `broken` while it has
    /// no runtime. It may play all the same ([`Self::has_problems`]).
    pub(super) fn shows_problems(&self, cue: CueId) -> bool {
        self.problems.current.contains_key(&cue) || self.has_problems(cue)
    }

    /// Whether the cue has static problems now that keep it from starting.
    /// Of an audition: or the output it would go to now cannot be used.
    pub(super) fn has_problems(&self, cue: CueId) -> bool {
        self.problems.stops(cue)
            || (self.side.as_ref())
                .is_some_and(|s| self.output_problem(cue, &s.outputs_now).is_some())
    }

    /// Whether `cue` is to be refused for static problems. Checks first that its cached
    /// problems still hold for the current workspace (a cue refused because of a model change
    /// the binary did not signal must not stay refused): if they do not, the problems are rebuilt
    /// (counted in `unsignalled_model_changes`). Only a cue about to be refused pays for this.
    ///
    /// An audition (`route`) is refused for its own output's problem too, never for one of the
    /// output it is sent away from.
    pub(super) fn refuses(&mut self, cue: CueId, route: Route, cx: &mut Ctx) -> bool {
        self.refuses_itself(cue, cx)
            || matches!(route, Route::Audition(on) if self.output_problem(cue, &on).is_some())
    }

    fn refuses_itself(&mut self, cue: CueId, cx: &mut Ctx) -> bool {
        if !self.problems.stops(cue) {
            return false;
        }
        let ws = cx.ws;
        let tree = self.problems.tree();
        let parent = (tree.parent(cue)).and_then(|group| self.cue_in(ws, group));
        let in_timeline = parent.is_some_and(is_timeline);
        let crossfade = parent.and_then(crossfade_of);
        let fresh = self
            .cue_in(ws, cue)
            .and_then(|c| {
                let facts = facts_of(
                    c,
                    |t| self.target_in(ws, t),
                    |p| {
                        ws.patches
                            .iter()
                            .find(|x| x.id == p)
                            .map(|x| x.outputs.len())
                    },
                    |n| ws.network_patches.iter().find(|x| x.id == n),
                    |m| ws.midi_patches.iter().find(|x| x.id == m),
                    |i| ws.input_patches.iter().any(|x| x.id == i),
                    |s| ws.stages.iter().any(|x| x.id == s),
                );
                with_crossfade(with_continue(facts, c, in_timeline), crossfade)
            })
            .map(|f| self.found(cue, &f, cx.ws))
            .unwrap_or_default();
        if self.problems.current.get(&cue) != Some(&fresh) {
            self.problems.unsignalled = self.problems.unsignalled.saturating_add(1);
            self.problems.pending = Pending::All;
            self.sync_problems(cx);
        }
        self.problems.stops(cue)
    }

    /// Why an audition of `cue` on `outputs` cannot play where it is sent; `None` for one sent
    /// nowhere, which always can. Where a row leaves the cue on its own output, that output's
    /// problem counts as it does in the show.
    pub(super) fn output_problem(
        &self,
        cue: CueId,
        outputs: &AuditionOutputs,
    ) -> Option<CueProblem> {
        let p = &self.problems;
        let f = p.model.facts.get(&cue)?;
        let own = |of: fn(&CueProblem) -> bool| combine(cue, f, p).into_iter().find(of);
        if f.patch_target.is_some() {
            return match outputs.patch_cues {
                AuditionPatchCues::None => None,
                AuditionPatchCues::Unchanged => own(is_sound_output),
            };
        }
        if let Some(t) = &f.timecode {
            return match outputs.timecode {
                AuditionOutput::None => None,
                AuditionOutput::Unchanged => own(is_sound_output),
                AuditionOutput::Patch(patch) => p.patch_problem(patch).or_else(|| {
                    let outputs = p.model.patch_ids.iter().find(|(id, _)| *id == patch);
                    channel_problem(patch, t.output, outputs.map(|(_, n)| *n))
                }),
            };
        }
        if f.network.is_some() {
            return match outputs.network {
                AuditionOutput::None => None,
                AuditionOutput::Unchanged => own(is_network_output),
                AuditionOutput::Patch(patch) => {
                    let on = p.model.network_patches.iter().find(|n| n.id == patch);
                    network_patch_problem(patch, on)
                }
            };
        }
        if f.midi.is_some() {
            return match outputs.midi {
                AuditionOutput::None => None,
                AuditionOutput::Unchanged => own(is_midi_output),
                // With no patch of its own the cue has nothing to send elsewhere.
                AuditionOutput::Patch(_) if own(|p| *p == CueProblem::MidiPatchUnset).is_some() => {
                    Some(CueProblem::MidiPatchUnset)
                }
                AuditionOutput::Patch(patch) => {
                    let on = p.model.midi_patches.iter().find(|m| m.id == patch);
                    match midi_patch_device(Some(patch), on) {
                        Ok((_, device)) => p.midi_device_problem(patch, &device),
                        Err(problem) => Some(problem),
                    }
                }
            };
        }
        if f.video.is_some() || f.text.is_some() {
            let picture = match outputs.video {
                AuditionVideo::None => None,
                // A window stands for the cue's own stage.
                AuditionVideo::Unchanged | AuditionVideo::Window => own(is_stage),
                AuditionVideo::Stage(stage) => (!p.model.stage_ids.contains(&stage))
                    .then_some(CueProblem::StageMissing { stage }),
            };
            if picture.is_some() {
                return picture;
            }
        }
        if f.audio.is_some() || f.mic.is_some() || self.video_sounds(cue) {
            return match outputs.audio {
                AuditionOutput::None => None,
                AuditionOutput::Unchanged => own(is_sound_output),
                AuditionOutput::Patch(patch) => p.patch_problem(patch),
            };
        }
        None
    }

    /// The rows of `outputs` that name a patch nothing can be heard or sent through now, with why:
    /// auditions sent there are skipped.
    pub fn audition_output_problems(
        &self,
        outputs: &AuditionOutputs,
    ) -> Vec<(AuditionRow, CueProblem)> {
        let p = &self.problems;
        let why = |row: AuditionRow| match row {
            AuditionRow::Audio { value } | AuditionRow::Timecode { value } => {
                p.patch_problem(value.patch()?)
            }
            AuditionRow::Midi { value } => {
                let patch = value.patch()?;
                let on = p.model.midi_patches.iter().find(|m| m.id == patch);
                match midi_patch_device(Some(patch), on) {
                    Ok((_, device)) => p.midi_device_problem(patch, &device),
                    Err(problem) => Some(problem),
                }
            }
            AuditionRow::Network { value } => {
                let patch = value.patch()?;
                let on = p.model.network_patches.iter().find(|n| n.id == patch);
                network_patch_problem(patch, on)
            }
            AuditionRow::Video { .. } | AuditionRow::PatchCues { .. } => None,
        };
        (outputs.rows().into_iter())
            .filter_map(|row| Some((row, why(row)?)))
            .collect()
    }

    /// Start of a call: bring the model's part up to date if the model changed.
    pub(super) fn sync_problems(&mut self, cx: &mut Ctx) {
        match std::mem::replace(&mut self.problems.pending, Pending::Clean) {
            Pending::Clean => {}
            Pending::All => self.rebuild_problems(cx),
            Pending::Cues {
                touched,
                structural,
                added,
            } => {
                // With the groups it left, read before the tree follows.
                self.shown.dirty.extend(&touched);
                let tree = &self.problems.model.tree;
                (self.shown.dirty).extend(structural.iter().flat_map(|c| tree.ancestors(*c)));
                if !structural.is_empty() {
                    self.playheads_before_edit(cx.ws, &structural);
                }
                if !self.update_problems(&touched, &structural, &added, cx) {
                    self.rebuild_problems(cx);
                }
                self.shown_look_inside(cx.ws, &structural);
            }
        }
    }

    /// The reference: the model's part and every cue's problems from scratch, then the groups'
    /// warnings recounted.
    fn rebuild_problems(&mut self, cx: &mut Ctx) {
        self.problems.pending = Pending::Clean;
        self.shown.all = true;
        // The playheads that leave their positions to the old index keep them first.
        self.keep_playhead_orders();
        self.problems.model = model_facts(cx.ws);
        self.problems.recounting = true;
        let cues: BTreeSet<CueId> = self
            .problems
            .current
            .keys()
            .chain(self.problems.model.facts.keys())
            .chain(&self.problems.started_broken)
            .copied()
            .collect();
        self.refresh(cues, cx);
        self.recount_below(cx);
    }

    /// Brings the model's part and the problems up to date for the edit that touched `touched`
    /// (`structural`: added, removed or moved), recomputing only those cues, the cues that
    /// target them and the groups around them. Returns false if the model cannot be followed
    /// from the footprint (the cue lists or patches changed, or the footprint did not name a
    /// cue that changed): the caller then rebuilds everything.
    fn update_problems(
        &mut self,
        touched: &BTreeSet<CueId>,
        structural: &BTreeSet<CueId>,
        added: &BTreeSet<CueId>,
        cx: &mut Ctx,
    ) -> bool {
        let ws = cx.ws;
        let model = &mut self.problems.model;
        let same_patches = ws
            .patches
            .iter()
            .map(|p| (p.id, p.outputs.len()))
            .eq(model.patch_ids.iter().copied())
            && ws.network_patches == model.network_patches
            && ws.midi_patches == model.midi_patches
            && ws
                .input_patches
                .iter()
                .map(|p| p.id)
                .eq(model.input_patch_ids.iter().copied())
            && ws
                .stages
                .iter()
                .map(|s| s.id)
                .eq(model.stage_ids.iter().copied());
        if !same_patches {
            return false;
        }
        let delta = match model.tree.reconcile(ws, touched, structural, added) {
            IndexChange::Delta(delta) => delta,
            IndexChange::Rebuilt => return false,
        };
        // Cues whose own facts are recomputed: those touched, new or in another place, then the
        // cues that target any of them or a cue that is gone.
        let mut recompute: BTreeSet<CueId> = (touched.iter())
            .chain(&delta.fresh)
            .chain(&delta.moved)
            .copied()
            .collect();
        for id in touched.iter().chain(&delta.fresh).chain(&delta.gone) {
            if let Some(dependents) = model.by_target.get(id) {
                recompute.extend(dependents.iter().copied());
            }
        }
        // What is gone has no facts to compute.
        recompute.retain(|id| model.tree.contains(*id));
        for id in &delta.gone {
            model.forget(*id);
            model.timelines.remove(id);
            model.crossfades.remove(id);
        }
        // A group that became a Timeline group, or is one no more, marks or clears the cues in it
        // that continue. Any other edit of a group leaves them alone, however many they are.
        let mut inside: Vec<CueId> = Vec::new();
        for id in &recompute {
            let Some(cue) = model.tree.locate(ws, *id) else {
                return false;
            };
            let changed = if is_timeline(cue) {
                model.timelines.insert(*id)
            } else {
                model.timelines.remove(id)
            };
            if changed {
                let continues = |c: &&Cue| c.continue_mode != ContinueMode::DoNotContinue;
                inside.extend(cue.children().iter().filter(continues).map(|c| c.id));
            }
            let crossfade = crossfade_of(cue).map(f64::to_bits);
            let was = match crossfade {
                Some(time) => model.crossfades.insert(*id, time),
                None => model.crossfades.remove(id),
            };
            if was != crossfade {
                inside.extend(cue.children().iter().map(|c| c.id));
            }
        }
        recompute.extend(inside);
        let mut computed = Vec::with_capacity(recompute.len());
        for id in &recompute {
            let Some(cue) = model.tree.locate(ws, *id) else {
                return false;
            };
            let facts = facts_of(
                cue,
                |t| Target::named(t, |t| model.tree.locate(ws, t), &ws.cue_lists),
                |p| {
                    ws.patches
                        .iter()
                        .find(|x| x.id == p)
                        .map(|x| x.outputs.len())
                },
                |n| ws.network_patches.iter().find(|x| x.id == n),
                |m| ws.midi_patches.iter().find(|x| x.id == m),
                |i| ws.input_patches.iter().any(|x| x.id == i),
                |s| ws.stages.iter().any(|x| x.id == s),
            );
            let in_timeline =
                (model.tree.parent(*id)).is_some_and(|group| model.timelines.contains(&group));
            let facts = with_continue(facts, cue, in_timeline);
            let crossfade = (model.tree.parent(*id))
                .and_then(|group| model.crossfades.get(&group))
                .map(|time| f64::from_bits(*time));
            computed.push((*id, with_crossfade(facts, crossfade), own_refs(cue)));
        }
        for (id, facts, target) in computed {
            model.set(id, facts, target);
        }

        // What a cue shows also depends on its runtime (a break by a lost device clears once
        // its patch maps; a run started broken shows `started_broken` once its problems are
        // fixed), but each of those changes only on an event that already refreshes the cue: a
        // patch or media status, or an edit that touches the cue or what it targets. A removed
        // cue is refreshed once more so it stops being shown.
        let mut refresh = recompute;
        // A group's length is its cues', so those around an edit are judged again too.
        let around: Vec<CueId> =
            (refresh.iter())
                .flat_map(|id| model.tree.ancestors(*id))
                .chain(delta.former_parents.iter().flat_map(|former| {
                    std::iter::once(*former).chain(model.tree.ancestors(*former))
                }))
                .filter(|group| model.is_crossfaded(*group))
                .collect();
        refresh.extend(around);
        refresh.extend(delta.gone.iter().copied());
        self.problems.recounting = true;
        self.problems.flips.clear();
        self.refresh(refresh, cx);
        self.recount_changed(&delta, cx);
        true
    }

    /// Recounts the groups whose descendants changed: those around a cue that was added,
    /// removed, moved or started or stopped being shown with problems (`flips`), by what each of
    /// their cues holds, deepest first. Reports the groups whose warning changed.
    fn recount_changed(&mut self, delta: &IndexDelta, cx: &mut Ctx) {
        let p = &mut self.problems;
        p.recounting = false;
        let flips = std::mem::take(&mut p.flips);
        let tree = &p.model.tree;
        let mut groups: BTreeSet<CueId> = BTreeSet::new();
        for cue in flips.iter().chain(&delta.fresh).chain(&delta.moved) {
            groups.extend(tree.ancestors(*cue));
        }
        // A new group has no count yet.
        groups.extend(
            delta
                .fresh
                .iter()
                .copied()
                .filter(|id| !tree.kids(CueContainer::Group(*id)).is_empty()),
        );
        for former in &delta.former_parents {
            groups.insert(*former);
            groups.extend(tree.ancestors(*former));
        }
        let mut was: BTreeMap<CueId, bool> = groups
            .iter()
            .map(|g| (*g, p.below.contains_key(g)))
            .collect();
        for gone in &delta.gone {
            if p.below.remove(gone).is_some() {
                was.insert(*gone, true);
            }
        }
        let mut by_depth: Vec<(usize, CueId)> = groups
            .into_iter()
            .map(|g| (tree.ancestors(g).count(), g))
            .collect();
        by_depth.sort_by(|a, b| b.cmp(a));
        for (_, group) in by_depth {
            let held: usize = tree
                .kids(CueContainer::Group(group))
                .iter()
                .map(|k| {
                    usize::from(p.current.contains_key(k) || p.started_broken.contains(k))
                        .saturating_add(p.below.get(k).copied().unwrap_or(0))
                })
                .fold(0, usize::saturating_add);
            if held == 0 {
                p.below.remove(&group);
            } else {
                p.below.insert(group, held);
            }
        }
        let changed: Vec<(CueId, bool)> = was
            .into_iter()
            .map(|(group, before)| (group, before, p.below.contains_key(&group)))
            .filter(|(_, before, warning)| warning != before)
            .map(|(group, _, warning)| (group, warning))
            .collect();
        for (group, warning) in changed {
            self.report_group_warning(group, warning, cx);
        }
    }

    /// Recounts every group's broken descendants from the rebuilt model and reports the groups
    /// whose warning changed (a deleted group that had one reports it gone, once).
    fn recount_below(&mut self, cx: &mut Ctx) {
        let p = &mut self.problems;
        p.recounting = false;
        p.flips.clear();
        let mut below: BTreeMap<CueId, usize> = BTreeMap::new();
        for cue in p.shown() {
            for group in p.model.tree.ancestors(cue) {
                let n = below.entry(group).or_default();
                *n = n.saturating_add(1);
            }
        }
        let old = std::mem::replace(&mut p.below, below);
        let flipped: BTreeSet<CueId> = old
            .keys()
            .filter(|g| !p.below.contains_key(g))
            .chain(p.below.keys().filter(|g| !old.contains_key(g)))
            .copied()
            .collect();
        let changed: Vec<(CueId, bool)> = flipped
            .into_iter()
            .map(|group| (group, p.below.contains_key(&group)))
            .collect();
        for (group, warning) in changed {
            self.report_group_warning(group, warning, cx);
        }
    }

    /// The cue started (`shown`) or stopped being shown with problems: updates the warning of
    /// every group around it, reporting those that changed.
    fn note_shown(&mut self, cue: CueId, shown: bool, cx: &mut Ctx) {
        let p = &mut self.problems;
        if p.recounting {
            p.flips.push(cue);
            return;
        }
        let mut changed = Vec::new();
        for group in p.model.tree.ancestors(cue) {
            let warning = if shown {
                let n = p.below.entry(group).or_default();
                *n = n.saturating_add(1);
                *n == 1
            } else {
                match p.below.get_mut(&group) {
                    Some(n) if *n > 1 => {
                        *n -= 1;
                        false
                    }
                    Some(_) => {
                        p.below.remove(&group);
                        true
                    }
                    None => false,
                }
            };
            if warning {
                changed.push(group);
            }
        }
        for group in changed {
            self.report_group_warning(group, shown, cx);
        }
    }

    /// A group's warning changed: reports it and, for a group with no runtime, the state it now
    /// shows (QLab 5: a group shows as broken while a descendant does; G6).
    fn report_group_warning(&mut self, group: CueId, warning: bool, cx: &mut Ctx) {
        cx.out.push(Action::GroupWarningChanged { group, warning });
        if !self.slots.contains_key(&group) && !self.shows_problems(group) {
            let state = if warning {
                super::CueState::Broken
            } else {
                super::CueState::Idle
            };
            cx.out.push(Action::StateChanged {
                cue: group,
                state,
                at: cx.now,
            });
        }
    }

    /// Checks the problem bookkeeping against a from-scratch rebuild for `ws`: the model's part
    /// (places, facts, the indexes), every cue's problems and the groups' warning counts. Call
    /// it with nothing pending (after a `handle`); `Err` says what differs. It rebuilds the
    /// whole model, so it is for tests and the edit cross-check (debug builds), where it is how a
    /// missed `model_changed` is counted and how the incremental path is held to the full rebuild.
    pub fn verify_problem_cache(&self, ws: &Workspace) -> Result<(), String> {
        let p = &self.problems;
        let fresh = model_facts(ws);
        let m = &p.model;
        let differs = [
            ("tree", fresh.tree == m.tree),
            ("timelines", fresh.timelines == m.timelines),
            ("facts", fresh.facts == m.facts),
            ("by_media", fresh.by_media == m.by_media),
            ("by_patch", fresh.by_patch == m.by_patch),
            ("by_target", fresh.by_target == m.by_target),
            ("target_of", fresh.target_of == m.target_of),
            ("patch_ids", fresh.patch_ids == m.patch_ids),
            ("stage_ids", fresh.stage_ids == m.stage_ids),
            (
                "network_patches",
                fresh.network_patches == m.network_patches,
            ),
            ("midi_patches", fresh.midi_patches == m.midi_patches),
            (
                "input_patch_ids",
                fresh.input_patch_ids == m.input_patch_ids,
            ),
        ]
        .into_iter()
        .find(|(_, same)| !same);
        if let Some((what, _)) = differs {
            return Err(format!("the model's {what} differ from a rebuild"));
        }
        let current: BTreeMap<CueId, Vec<CueProblem>> = fresh
            .facts
            .iter()
            .map(|(id, f)| (*id, self.found(*id, f, ws)))
            .filter(|(_, v)| !v.is_empty())
            .collect();
        if current != p.current {
            return Err("the cues' problems differ from a rebuild".to_owned());
        }
        let mut below: BTreeMap<CueId, usize> = BTreeMap::new();
        for cue in p.shown() {
            for group in fresh.tree.ancestors(cue) {
                let n = below.entry(group).or_default();
                *n = n.saturating_add(1);
            }
        }
        if below != p.below {
            return Err("the groups' warning counts differ from a recount".to_owned());
        }
        Ok(())
    }

    /// Records what the binary reported about media files and patches, and recomputes the
    /// problems of the cues on them only. A patch's new resolution that changes nothing its
    /// cues show (a mapped patch reported mapped, to the same or another device, for the first
    /// time or again) recomputes none of them, unless a cue its lost device broke can come back:
    /// a 2,000-cue doc opening beside a playing one would otherwise recompute every cue in one
    /// wake.
    pub(super) fn availability(
        &mut self,
        media: Vec<(MediaRef, MediaStatus)>,
        patches: Vec<(PatchId, PatchResolution)>,
        cx: &mut Ctx,
    ) {
        let mut cues = BTreeSet::new();
        let lost = self.slots.values().any(|s| {
            matches!(
                s,
                Slot::Broken(BrokenReason::DeviceLost)
                    | Slot::Lost(Lost {
                        clears_on_return: true,
                        ..
                    })
            )
        });
        let p = &mut self.problems;
        for (file, status) in media {
            let key = file.as_str();
            let changed = match status {
                MediaStatus::Unknown => p.media.remove(key).is_some(),
                status => p.media.insert(key.to_owned(), status.clone()) != Some(status),
            };
            if changed && let Some(on) = p.model.by_media.get(key) {
                cues.extend(on.iter().copied());
            }
        }
        for (patch, resolution) in patches {
            let old = p.patches.insert(patch, resolution.clone());
            let changed = shown(old.as_ref()) != shown(Some(&resolution));
            let back = lost && shown(Some(&resolution)).is_none() && !is_mapped(old.as_ref());
            if (changed || back)
                && let Some(on) = p.model.by_patch.get(&patch)
            {
                cues.extend(on.iter().copied());
            }
        }
        self.refresh(cues, cx);
    }

    /// Records which Video cues' files have sound, and recomputes the problems of the cues on
    /// the files whose answer changed only.
    pub(super) fn media_sound(&mut self, media: Vec<(MediaRef, bool)>, cx: &mut Ctx) {
        let mut cues = BTreeSet::new();
        let p = &mut self.problems;
        for (file, sounds) in media {
            let key = file.as_str();
            let changed = if sounds {
                p.sound.insert(key.to_owned())
            } else {
                p.sound.remove(key)
            };
            if changed && let Some(on) = p.model.by_media.get(key) {
                cues.extend(on.iter().copied());
            }
        }
        self.refresh(cues, cx);
    }

    /// Records which fonts the stage host found missing, and recomputes the problems of the
    /// Text cues in fonts whose answer changed only.
    pub(super) fn font_status(&mut self, fonts: Vec<(String, bool)>, cx: &mut Ctx) {
        let p = &mut self.problems;
        let mut changed = BTreeSet::new();
        for (font, missing) in fonts {
            let differs = if missing {
                p.missing_fonts.insert(font.clone())
            } else {
                p.missing_fonts.remove(&font)
            };
            if differs {
                changed.insert(font);
            }
        }
        let cues: BTreeSet<CueId> = p
            .model
            .facts
            .iter()
            .filter(|(_, f)| {
                (f.text.as_ref()).is_some_and(|t| t.fonts.iter().any(|font| changed.contains(font)))
            })
            .map(|(cue, _)| *cue)
            .collect();
        self.refresh(cues, cx);
    }

    /// Records which MIDI output devices are present, and recomputes the problems of the MIDI
    /// cues on a patch whose device came or went only.
    pub(super) fn midi_outputs(&mut self, devices: Vec<String>, cx: &mut Ctx) {
        let p = &mut self.problems;
        let now: BTreeSet<String> = devices.into_iter().collect();
        let before = p.midi_outputs.replace(now.clone());
        let heard =
            |name: &str, set: Option<&BTreeSet<String>>| set.is_none_or(|s| s.contains(name));
        let cues: BTreeSet<CueId> = p
            .model
            .facts
            .iter()
            .filter(|(_, f)| {
                f.midi
                    .as_ref()
                    .and_then(|m| m.device.as_ref())
                    .is_some_and(|(_, name)| {
                        heard(name, before.as_ref()) != heard(name, Some(&now))
                    })
            })
            .map(|(cue, _)| *cue)
            .collect();
        self.refresh(cues, cx);
    }

    /// Records what an audio input patch reads now, and recomputes the problems of the Mic cues
    /// on it only, when that changed.
    pub(super) fn input_status(
        &mut self,
        patch: InputPatchId,
        resolution: InputResolution,
        cx: &mut Ctx,
    ) {
        let p = &mut self.problems;
        if p.inputs.insert(patch, resolution.clone()) == Some(resolution) {
            return;
        }
        let cues: BTreeSet<CueId> = p
            .model
            .facts
            .iter()
            .filter(|(_, f)| {
                (f.mic.as_ref()).is_some_and(|m| m.input.is_some_and(|(i, _)| i == patch))
            })
            .map(|(cue, _)| *cue)
            .collect();
        self.refresh(cues, cx);
    }

    /// Records which Audio and Video cues' slices the binary found unplayable (and which no longer are),
    /// and recomputes the problems of those cues only.
    pub(super) fn slice_problems(
        &mut self,
        cues: Vec<(CueId, Option<SliceProblem>)>,
        cx: &mut Ctx,
    ) {
        let p = &mut self.problems;
        let mut changed = BTreeSet::new();
        for (cue, reason) in cues {
            // Reported against the model as it is now (the binary checks the current workspace).
            let key = p.model.facts.get(&cue).and_then(|f| {
                f.audio
                    .as_ref()
                    .map(|a| a.plan.clone())
                    .or_else(|| f.video.as_ref().and_then(|v| v.plan.clone()))
            });
            let differs = match (reason, key) {
                (Some(reason), Some(key)) => {
                    let entry = (reason, key);
                    p.slices.insert(cue, entry.clone()) != Some(entry)
                }
                // Not an Audio or Video cue (any more): nothing to hold the report against.
                (Some(_), None) | (None, _) => p.slices.remove(&cue).is_some(),
            };
            if differs {
                changed.insert(cue);
            }
        }
        self.refresh(changed, cx);
    }

    /// The cue's problems: the model's and the binary's ([`judge`]), and what its length shows.
    fn found(&self, cue: CueId, f: &Facts, ws: &Workspace) -> Vec<CueProblem> {
        let mut found = judge(cue, f, &self.problems);
        if let Some(time) = f.crossfade {
            let cx = Ctx::bare(ws, 0);
            let length = (self.cue_in(ws, cue)).and_then(|c| self.set_length(c, &cx));
            if length.is_some_and(|length| length < cx.secs(time, &self.config)) {
                found.push(CueProblem::ShorterThanCrossfade);
            }
        }
        found
    }

    /// The lengths of `cues` changed: judges again those of them, and the groups around them,
    /// that a crossfade holds to a length.
    pub(super) fn judge_lengths(&mut self, cues: &[CueId], cx: &mut Ctx) {
        let model = &self.problems.model;
        let held: BTreeSet<CueId> = (cues.iter())
            .flat_map(|cue| std::iter::once(*cue).chain(model.tree.ancestors(*cue)))
            .filter(|cue| model.is_crossfaded(*cue))
            .collect();
        self.refresh(held, cx);
    }

    /// Recomputes the problems of `cues` and reports those that changed. A loaded cue that
    /// became broken is unloaded (it cannot start). A cue with a runtime keeps it: its runtime
    /// state is reported until it ends.
    fn refresh(&mut self, cues: BTreeSet<CueId>, cx: &mut Ctx) {
        for cue in cues {
            // A cue broken by a lost device can play again once its patch is mapped again, and
            // one whose wait the loss froze is idle again (QLab 5); one that was playing keeps
            // its paused mark until the operator clears it.
            let cleared = if matches!(
                self.slots.get(&cue),
                Some(
                    Slot::Broken(BrokenReason::DeviceLost)
                        | Slot::Lost(Lost {
                            clears_on_return: true,
                            ..
                        })
                )
            ) && self.device_back(cue)
            {
                // Reported once the problems below are up to date, so the cue does not show
                // broken for a moment on the stale ones.
                let before = self.state(cue);
                self.slots.remove(&cue);
                Some(before)
            } else {
                None
            };
            self.problems.checks = self.problems.checks.saturating_add(1);
            let new = (self.problems.model.facts.get(&cue))
                .map(|f| self.found(cue, f, cx.ws))
                .unwrap_or_default();
            let started_broken =
                new.iter().all(CueProblem::lets_play) && self.runs_started_broken(cue);
            let shown_now: &[CueProblem] = if started_broken { STARTED_BROKEN } else { &new };
            let same = self.problems(cue) == shown_now;
            let held = (self.problems.current.get(&cue)).map_or(&[][..], Vec::as_slice);
            if held != new.as_slice() {
                self.shown.dirty.insert(cue);
            }
            if same && held == new.as_slice() {
                if let Some(before) = cleared {
                    self.report(cue, before, cx.now, cx);
                }
                continue;
            }
            let was_shown = !self.problems(cue).is_empty();
            let before = cleared.unwrap_or_else(|| self.state(cue));
            let p = &mut self.problems;
            if new.is_empty() {
                p.current.remove(&cue);
            } else {
                p.current.insert(cue, new);
            }
            if started_broken {
                p.started_broken.insert(cue);
            } else {
                p.started_broken.remove(&cue);
            }
            let shown = self.problems(cue).to_vec();
            if !same && self.problems.model.tree.contains(cue) {
                cx.out.push(Action::ProblemsChanged {
                    cue,
                    problems: shown.clone(),
                });
            }
            if was_shown != !shown.is_empty() {
                self.note_shown(cue, !shown.is_empty(), cx);
            }
            if self.problems.stops(cue)
                && matches!(self.slots.get(&cue), Some(Slot::Loaded(_)))
                && let Some(slot) = self.slots.remove(&cue)
            {
                super::release(cue, &slot, false, cx);
            }
            self.report(cue, before, cx.now, cx);
        }
    }

    /// Whether the cue has a run that was started broken, or broke before its action.
    fn runs_started_broken(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(r)) if r.static_broken)
    }

    /// The cue's runtime may have changed: one shown as started broken whose run has ended shows
    /// the problems it has left, if any.
    pub(super) fn settle_problems(&mut self, cue: CueId, cx: &mut Ctx) {
        if self.problems.started_broken.contains(&cue) && !self.runs_started_broken(cue) {
            self.problems.started_broken.remove(&cue);
            let problems = self.problems(cue).to_vec();
            let shown = !problems.is_empty();
            cx.out.push(Action::ProblemsChanged { cue, problems });
            if !shown {
                self.note_shown(cue, false, cx);
            }
        }
    }
}

/// What a cue on a patch shows of its resolution: nothing while it is mapped or unreported.
fn shown(r: Option<&PatchResolution>) -> Option<&PatchResolution> {
    r.filter(|r| !matches!(r, PatchResolution::Mapped { .. }))
}

fn is_mapped(r: Option<&PatchResolution>) -> bool {
    matches!(r, Some(PatchResolution::Mapped { .. }))
}

/// A cue's problems, as `p` holds them ([`Problems::for_auditions`]).
fn judge(cue: CueId, f: &Facts, p: &Problems) -> Vec<CueProblem> {
    let mut found = combine(cue, f, p);
    if p.auditions {
        found.retain(|problem| !is_output(problem));
    }
    found
}

/// A cue's problems in their order: target, nothing to fade, media, slices, patch or device,
/// network destination.
fn combine(cue: CueId, f: &Facts, p: &Problems) -> Vec<CueProblem> {
    let (media, patches) = (&p.media, &p.patches);
    let mut found: Vec<CueProblem> = f.target.iter().chain(&f.new_target).cloned().collect();
    if f.nothing_to_fade {
        found.push(CueProblem::NothingToFade);
    }
    if let Some((list, effect)) = f.effect_missing {
        found.push(CueProblem::EffectMissing { list, effect });
    }
    if f.path_too_short {
        found.push(CueProblem::PathTooShort);
    }
    if let Some(a) = &f.audio {
        match &a.media {
            None => found.push(CueProblem::NoMedia),
            Some(file) => match media.get(file.as_str()).map(MediaStatus::for_audio) {
                Some(MediaStatus::Missing) => {
                    found.push(CueProblem::MediaMissing {
                        media: file.clone(),
                    });
                }
                Some(MediaStatus::Unsupported { reason }) => {
                    found.push(CueProblem::MediaUnsupported {
                        media: file.clone(),
                        reason: reason.clone(),
                    });
                }
                // Slices are planned against the file's probe: a file that is missing or
                // cannot be played has no slices to judge.
                // `for_audio` never gives a status by kind.
                Some(
                    MediaStatus::Available | MediaStatus::Unknown | MediaStatus::ByKind { .. },
                )
                | None => {
                    if let Some((problem, key)) = p.slices.get(&cue)
                        && *key == a.plan
                    {
                        found.push(problem.problem());
                    }
                }
            },
        }
        if !a.patch_exists {
            found.push(CueProblem::PatchMissing { patch: a.patch });
        } else if let Some(resolution) = patches.get(&a.patch)
            && !matches!(resolution, PatchResolution::Mapped { .. })
        {
            found.push(CueProblem::DeviceUnavailable {
                patch: a.patch,
                resolution: resolution.clone(),
            });
        }
    }
    if let Some(t) = &f.patch_target {
        if !t.exists {
            found.push(CueProblem::PatchMissing { patch: t.patch });
        } else if t.plays
            && let Some(resolution) = patches.get(&t.patch)
            && !matches!(resolution, PatchResolution::Mapped { .. })
        {
            found.push(CueProblem::DeviceUnavailable {
                patch: t.patch,
                resolution: resolution.clone(),
            });
        }
    }
    if let Some(n) = &f.network {
        found.extend(n.fixed.iter().cloned());
    }
    if let Some(m) = &f.midi {
        found.extend(m.fixed.iter().cloned());
        if let Some((patch, name)) = &m.device {
            found.extend(p.midi_device_problem(*patch, name));
        }
    }
    if let Some(v) = &f.video {
        match media_problem(v.media.as_ref(), media) {
            Some(problem) => found.push(problem),
            // As an Audio cue's: judged only against a file that plays.
            None => {
                if let Some((problem, key)) = p.slices.get(&cue)
                    && v.plan.as_ref() == Some(key)
                {
                    found.push(problem.problem());
                }
            }
        }
        // Its sound needs its patch as an Audio cue's does; a file without sound never does.
        if v.media
            .as_ref()
            .is_some_and(|m| p.sound.contains(m.as_str()))
        {
            match v.patch {
                None => found.push(CueProblem::NoPatch),
                Some(patch) if !v.patch_exists => found.push(CueProblem::PatchMissing { patch }),
                Some(patch) => {
                    if let Some(resolution) = patches.get(&patch)
                        && !matches!(resolution, PatchResolution::Mapped { .. })
                    {
                        found.push(CueProblem::DeviceUnavailable {
                            patch,
                            resolution: resolution.clone(),
                        });
                    }
                }
            }
        }
        match v.stage {
            None => found.push(CueProblem::NoStage),
            Some(stage) if !v.stage_exists => found.push(CueProblem::StageMissing { stage }),
            Some(_) => {}
        }
    }
    if let Some(t) = &f.timecode {
        if !t.patch_exists {
            found.push(CueProblem::PatchMissing { patch: t.patch });
        } else if let Some(resolution) = patches.get(&t.patch)
            && !matches!(resolution, PatchResolution::Mapped { .. })
        {
            found.push(CueProblem::DeviceUnavailable {
                patch: t.patch,
                resolution: resolution.clone(),
            });
        }
        found.extend(t.channel.iter().cloned());
    }
    if let Some(m) = &f.mic {
        found.extend(m.fixed.iter().cloned());
        if let Some((patch, needed)) = m.input {
            match p.inputs.get(&patch) {
                Some(InputResolution::Available { channels, .. }) if *channels < needed => {
                    found.push(CueProblem::InputChannelsMissing {
                        patch,
                        needed,
                        available: *channels,
                    });
                }
                Some(InputResolution::Available { .. }) | None => {}
                Some(resolution) => found.push(CueProblem::InputUnavailable {
                    patch,
                    resolution: resolution.clone(),
                }),
            }
        }
        if let Some(patch) = m.patch
            && let Some(resolution) = patches.get(&patch)
            && !matches!(resolution, PatchResolution::Mapped { .. })
        {
            found.push(CueProblem::DeviceUnavailable {
                patch,
                resolution: resolution.clone(),
            });
        }
    }
    if let Some(t) = &f.text {
        if let Some(font) = t.fonts.iter().find(|f| p.missing_fonts.contains(*f)) {
            found.push(CueProblem::MissingFont { font: font.clone() });
        }
        if t.invalid_size {
            found.push(CueProblem::InvalidSize);
        }
        match t.stage {
            None => found.push(CueProblem::NoStage),
            Some(stage) if !t.stage_exists => found.push(CueProblem::StageMissing { stage }),
            Some(_) => {}
        }
    }
    // Last: what keeps the cue from playing comes first.
    if f.continue_in_timeline {
        found.push(CueProblem::ContinueInTimeline);
    }
    found
}

/// What the binary's report on a Video cue's media file makes of it: no file, missing or unplayable.
fn media_problem(
    file: Option<&MediaRef>,
    media: &BTreeMap<String, MediaStatus>,
) -> Option<CueProblem> {
    let Some(file) = file else {
        return Some(CueProblem::NoMedia);
    };
    match media.get(file.as_str()).map(MediaStatus::for_video) {
        Some(MediaStatus::Missing) => Some(CueProblem::MediaMissing {
            media: file.clone(),
        }),
        Some(MediaStatus::Unsupported { reason }) => Some(CueProblem::MediaUnsupported {
            media: file.clone(),
            reason: reason.clone(),
        }),
        Some(MediaStatus::Available | MediaStatus::Unknown | MediaStatus::ByKind { .. }) | None => {
            None
        }
    }
}

/// The model's part of every cue's problems, from scratch (the reference the incremental
/// updates must equal). With duplicate ids the first cue with the id counts (`CueIndex`).
fn model_facts(ws: &Workspace) -> ModelFacts {
    let mut order: Vec<&Cue> = Vec::new();
    let tree = CueIndex::build_visiting(ws, |c| order.push(c));
    let by_id: HashMap<CueId, &Cue> = order.iter().map(|c| (c.id, *c)).collect();
    let patches: HashMap<PatchId, usize> =
        ws.patches.iter().map(|p| (p.id, p.outputs.len())).collect();
    let network: HashMap<NetworkPatchId, &NetworkPatch> =
        ws.network_patches.iter().map(|p| (p.id, p)).collect();
    let stages: HashSet<StageId> = ws.stages.iter().map(|s| s.id).collect();
    let mut out = ModelFacts {
        tree,
        patch_ids: ws.patches.iter().map(|p| (p.id, p.outputs.len())).collect(),
        network_patches: ws.network_patches.clone(),
        midi_patches: ws.midi_patches.clone(),
        stage_ids: ws.stages.iter().map(|s| s.id).collect(),
        input_patch_ids: ws.input_patches.iter().map(|p| p.id).collect(),
        timelines: (order.iter().filter(|c| is_timeline(c)).map(|c| c.id)).collect(),
        crossfades: (order.iter())
            .filter_map(|c| Some((c.id, crossfade_of(c)?.to_bits())))
            .collect(),
        ..ModelFacts::default()
    };
    for cue in order {
        let facts = facts_of(
            cue,
            |t| Target::named(t, |t| by_id.get(&t).copied(), &ws.cue_lists),
            |p| patches.get(&p).copied(),
            |n| network.get(&n).copied(),
            |m| ws.midi_patches.iter().find(|x| x.id == m),
            |i| ws.input_patches.iter().any(|x| x.id == i),
            |s| stages.contains(&s),
        );
        let in_timeline =
            (out.tree.parent(cue.id)).is_some_and(|group| out.timelines.contains(&group));
        let facts = with_continue(facts, cue, in_timeline);
        let crossfade = (out.tree.parent(cue.id))
            .and_then(|group| out.crossfades.get(&group))
            .map(|time| f64::from_bits(*time));
        out.set(cue.id, with_crossfade(facts, crossfade), own_refs(cue));
    }
    out
}

impl ModelFacts {
    /// Whether `cue` lies right inside a playlist with a crossfade.
    fn is_crossfaded(&self, cue: CueId) -> bool {
        self.facts.get(&cue).is_some_and(|f| f.crossfade.is_some())
    }

    /// Replaces what the model says about `id`, keeping the indexes in step.
    fn set(&mut self, id: CueId, facts: Option<Facts>, refs: Refs) {
        self.forget(id);
        if let Some(facts) = &facts
            && let Some(audio) = &facts.audio
        {
            if let Some(file) = &audio.media {
                self.by_media
                    .entry(file.as_str().to_owned())
                    .or_default()
                    .insert(id);
            }
            self.by_patch.entry(audio.patch).or_default().insert(id);
        }
        if let Some(video) = facts.as_ref().and_then(|f| f.video.as_ref()) {
            if let Some(file) = &video.media {
                self.by_media
                    .entry(file.as_str().to_owned())
                    .or_default()
                    .insert(id);
            }
            if let Some(patch) = video.patch {
                self.by_patch.entry(patch).or_default().insert(id);
            }
        }
        if let Some(t) = facts.as_ref().and_then(|f| f.timecode.as_ref()) {
            self.by_patch.entry(t.patch).or_default().insert(id);
        }
        if let Some(patch) = facts.as_ref().and_then(|f| f.mic.as_ref()?.patch) {
            self.by_patch.entry(patch).or_default().insert(id);
        }
        if let Some(t) = facts.as_ref().and_then(|f| f.patch_target.as_ref()) {
            self.by_patch.entry(t.patch).or_default().insert(id);
        }
        if let Some(facts) = facts {
            self.facts.insert(id, facts);
        }
        for target in refs.iter().flatten() {
            self.by_target.entry(*target).or_default().insert(id);
        }
        if refs.iter().any(Option::is_some) {
            self.target_of.insert(id, refs);
        }
    }

    /// Drops everything the model says about `id`: its facts and its entries in the indexes.
    /// What other cues say about `id` as their target stays (they are recomputed when it
    /// matters).
    fn forget(&mut self, id: CueId) {
        let removed = self.facts.remove(&id);
        let video_patch = (removed.as_ref())
            .and_then(|f| f.video.as_ref())
            .and_then(|v| v.patch);
        let timecode_patch = (removed.as_ref())
            .and_then(|f| f.timecode.as_ref())
            .map(|t| t.patch);
        let target_patch = (removed.as_ref())
            .and_then(|f| f.patch_target.as_ref())
            .map(|t| t.patch);
        let mic_patch = (removed.as_ref()).and_then(|f| f.mic.as_ref()?.patch);
        for patch in video_patch
            .into_iter()
            .chain(timecode_patch)
            .chain(target_patch)
            .chain(mic_patch)
        {
            if let Some(on) = self.by_patch.get_mut(&patch) {
                on.remove(&id);
                if on.is_empty() {
                    self.by_patch.remove(&patch);
                }
            }
        }
        if let Some(file) = removed
            .as_ref()
            .and_then(|f| f.video.as_ref())
            .and_then(|v| v.media.as_ref())
            && let Some(on) = self.by_media.get_mut(file.as_str())
        {
            on.remove(&id);
            if on.is_empty() {
                self.by_media.remove(file.as_str());
            }
        }
        if let Some(audio) = removed.and_then(|f| f.audio) {
            if let Some(file) = &audio.media
                && let Some(on) = self.by_media.get_mut(file.as_str())
            {
                on.remove(&id);
                if on.is_empty() {
                    self.by_media.remove(file.as_str());
                }
            }
            if let Some(on) = self.by_patch.get_mut(&audio.patch) {
                on.remove(&id);
                if on.is_empty() {
                    self.by_patch.remove(&audio.patch);
                }
            }
        }
        for target in self.target_of.remove(&id).iter().flatten().flatten() {
            if let Some(on) = self.by_target.get_mut(target) {
                on.remove(&id);
                if on.is_empty() {
                    self.by_target.remove(target);
                }
            }
        }
    }
}

/// What is wrong with network patch `patch`, `on` as the workspace has it.
fn network_patch_problem(patch: NetworkPatchId, on: Option<&NetworkPatch>) -> Option<CueProblem> {
    let Some(on) = on else {
        return Some(CueProblem::NetworkPatchMissing { patch });
    };
    match check_endpoint(&on.host, on.port) {
        Ok(HostKind::Name | HostKind::Ip) => None,
        Err(issue) => Some(CueProblem::NetworkHostInvalid {
            patch,
            reason: issue.to_string(),
        }),
    }
}

/// The device a MIDI patch names, `on` as the workspace has it, or why it names none.
fn midi_patch_device(
    patch: Option<MidiPatchId>,
    on: Option<&MidiPatch>,
) -> Result<(MidiPatchId, String), CueProblem> {
    let patch = patch.ok_or(CueProblem::MidiPatchUnset)?;
    match on {
        None => Err(CueProblem::MidiPatchMissing { patch }),
        Some(on) => {
            (on.device.clone().map(|name| (patch, name))).ok_or(CueProblem::MidiDeviceMissing {
                patch,
                device: None,
            })
        }
    }
}

/// What is wrong with a Timecode cue's output `channel` (0: none chosen) on a patch of `outputs`
/// (`None`: not in the workspace).
fn channel_problem(patch: PatchId, channel: u16, outputs: Option<usize>) -> Option<CueProblem> {
    match outputs {
        _ if channel == 0 => Some(CueProblem::NoChannel),
        Some(n) if usize::from(channel) > n => Some(CueProblem::ChannelMissing { patch, channel }),
        _ => None,
    }
}

/// The cues another cue's problems depend on: its target and a Target cue's new target.
type Refs = [Option<CueId>; 2];

/// The cues `cue` names: its target, if it is a targeting kind with one set, and a Target cue's
/// new target.
fn own_refs(cue: &Cue) -> Refs {
    let target = if cue.kind.has_target() {
        cue.kind.target()
    } else {
        None
    };
    [target, cue.kind.new_target()]
}

/// Whether `cue` is a group whose children all start together, whatever their continue modes.
fn is_timeline(cue: &Cue) -> bool {
    matches!(
        cue.kind,
        CueKind::Group {
            mode: GroupMode::Timeline,
            ..
        }
    )
}

/// `facts` of `cue` with what its place adds: a continue nothing comes of, for a cue right inside a
/// Timeline group (`in_timeline`).
fn with_continue(facts: Option<Facts>, cue: &Cue, in_timeline: bool) -> Option<Facts> {
    if !in_timeline || cue.continue_mode == ContinueMode::DoNotContinue {
        return facts;
    }
    Some(Facts {
        continue_in_timeline: true,
        ..facts.unwrap_or_default()
    })
}

/// The time of `cue`'s crossfade, seconds, if it is a playlist with one on.
fn crossfade_of(cue: &Cue) -> Option<f64> {
    match &cue.kind {
        CueKind::Group {
            mode: GroupMode::Playlist { .. },
            crossfade,
            ..
        } if crossfade.on => Some(crossfade.duration),
        _ => None,
    }
}

/// `facts` with the crossfade of the playlist right around the cue.
fn with_crossfade(facts: Option<Facts>, crossfade: Option<f64>) -> Option<Facts> {
    if crossfade.is_none() {
        return facts;
    }
    Some(Facts {
        crossfade,
        ..facts.unwrap_or_default()
    })
}

/// What the model says about `cue` itself, or `None` for one with nothing to judge. `target_of`
/// gives another cue, or a list (`None`: not in the workspace).
fn facts_of<'w>(
    cue: &Cue,
    target_of: impl Fn(CueId) -> Option<Target<'w>>,
    patch_outputs: impl Fn(PatchId) -> Option<usize>,
    network_patch: impl Fn(NetworkPatchId) -> Option<&'w NetworkPatch>,
    midi_patch: impl Fn(MidiPatchId) -> Option<&'w MidiPatch>,
    input_patch_exists: impl Fn(InputPatchId) -> bool,
    stage_exists: impl Fn(StageId) -> bool,
) -> Option<Facts> {
    let patch_exists = |p: PatchId| patch_outputs(p).is_some();
    let aimed_at_patch = cue.kind.target_type() == TargetType::Patch;
    // Aimed at a patch: the patch is its target (its own problems below), and the cue it keeps
    // for switching back counts for nothing.
    let patch_target = match cue.kind.target_patch() {
        Some(patch) if aimed_at_patch => Some(PatchTargetFacts {
            patch,
            exists: patch_exists(patch),
            plays: matches!(cue.kind, CueKind::Fade { .. }),
        }),
        _ => None,
    };
    let target = if aimed_at_patch {
        cue.kind
            .target_patch()
            .is_none()
            .then_some(CueProblem::NoTarget)
    } else if cue.kind.has_target() {
        match cue.kind.target() {
            None => Some(CueProblem::NoTarget),
            Some(target) if target == cue.id => Some(CueProblem::TargetSelf),
            Some(target) => match target_of(target) {
                None => Some(CueProblem::TargetMissing { target }),
                Some(named) if !can_target(&cue.kind, named) => {
                    Some(CueProblem::TargetWrongKind { target })
                }
                Some(_) => None,
            },
        }
    } else {
        None
    };
    // A Target cue's new target: there, with a number, and one its target can act on. Judged
    // against the target only while the target is there and of a kind it can retarget.
    let new_target = match &cue.kind {
        CueKind::Target { target, new_target } => match new_target {
            None => Some(CueProblem::NoNewTarget),
            Some(new) => match target_of(*new) {
                None => Some(CueProblem::NewTargetMissing { target: *new }),
                Some(n) => {
                    let problem = match target.and_then(&target_of) {
                        Some(Target::Cue(t)) if can_target(&cue.kind, Target::Cue(t)) => {
                            retarget_problem(t, n)
                        }
                        _ => n.number().is_none().then_some(Retarget::Unnumbered),
                    };
                    problem.map(|p| match p {
                        Retarget::WrongKind => CueProblem::NewTargetWrongKind { target: *new },
                        Retarget::Unnumbered => CueProblem::NewTargetUnnumbered { target: *new },
                    })
                }
            },
        },
        _ => None,
    };
    let audio = match &cue.kind {
        CueKind::Audio { media, patch, .. } => PlanKey::of(&cue.kind).map(|plan| AudioFacts {
            media: media.clone(),
            patch: *patch,
            patch_exists: patch_exists(*patch),
            plan,
        }),
        _ => None,
    };
    let network = match &cue.kind {
        CueKind::Network {
            destination,
            address,
            args,
            send,
        } => {
            let patch = *destination;
            let mut fixed = Vec::new();
            fixed.extend(network_patch_problem(patch, network_patch(patch)));
            let on = network_patch(patch).map_or(NetworkMessageType::Osc, |p| p.message);
            if on.is_osc() {
                // With a fade's tokens and the values they may stand for.
                if let Err(issue) = send.check(address, args) {
                    fixed.push(CueProblem::NetworkMessageInvalid {
                        reason: issue.to_string(),
                    });
                }
                if send.path_too_short() {
                    fixed.push(CueProblem::PathTooShort);
                }
            } else if let Err(problem) = send.single_message(on, address, args) {
                fixed.push(CueProblem::NetworkTextInvalid { problem });
            }
            Some(NetworkFacts { fixed })
        }
        _ => None,
    };
    let midi = match &cue.kind {
        CueKind::Midi { patch, message } => {
            let mut fixed = Vec::new();
            let mut device = None;
            match midi_patch_device(*patch, patch.and_then(&midi_patch)) {
                Ok(on) => device = Some(on),
                Err(problem) => fixed.push(problem),
            }
            if let Some(crate::midi::MidiCueProblem::SysEx(problem)) = message.problem() {
                fixed.push(CueProblem::MidiSysexInvalid { problem });
            }
            Some(MidiFacts { fixed, device })
        }
        _ => None,
    };
    let video = match &cue.kind {
        CueKind::Video {
            media,
            stage,
            sound,
            ..
        } => Some(VideoFacts {
            media: media.clone(),
            stage: *stage,
            stage_exists: stage.is_some_and(&stage_exists),
            patch: sound.patch,
            patch_exists: sound.patch.is_some_and(patch_exists),
            plan: PlanKey::of(&cue.kind),
        }),
        _ => None,
    };
    // QLab 5 (manual p. 378): output 0 is none, so a new Timecode cue is broken until one is
    // chosen; an output beyond the patch's is broken too (only judged while the patch exists).
    let timecode = match &cue.kind {
        CueKind::Timecode { patch, channel, .. } => {
            let outputs = patch_outputs(*patch);
            Some(TimecodeFacts {
                patch: *patch,
                patch_exists: outputs.is_some(),
                output: *channel,
                channel: channel_problem(*patch, *channel, outputs),
            })
        }
        _ => None,
    };
    // QLab 5 (manual p. 188): unpatched input or output is broken; the device's problems
    // come from the binary's reports.
    let mic = match &cue.kind {
        CueKind::Mic {
            input_patch,
            channels,
            first_channel,
            patch,
            ..
        } => {
            let mut fixed = Vec::new();
            let input = match *input_patch {
                None => {
                    fixed.push(CueProblem::NoInputPatch);
                    None
                }
                Some(id) if !input_patch_exists(id) => {
                    fixed.push(CueProblem::InputPatchMissing { patch: id });
                    None
                }
                Some(id) => Some((id, first_channel.saturating_add(channels.saturating_sub(1)))),
            };
            let patch = match *patch {
                None => {
                    fixed.push(CueProblem::NoPatch);
                    None
                }
                Some(id) if !patch_exists(id) => {
                    fixed.push(CueProblem::PatchMissing { patch: id });
                    None
                }
                Some(id) => Some(id),
            };
            Some(MicFacts {
                fixed,
                input,
                patch,
            })
        }
        _ => None,
    };
    let text = match &cue.kind {
        CueKind::Text { stage, style, .. } => Some(TextFacts {
            stage: *stage,
            stage_exists: stage.is_some_and(&stage_exists),
            fonts: style.fonts().into_iter().map(str::to_owned).collect(),
            invalid_size: style.size_invalid(),
        }),
        _ => None,
    };
    // A ticked picture value is something to fade (QLab 5 manual p. 247: a level or a
    // parameter) only for a target that has a picture: a Video cue, or a target not set or not
    // there yet (its own problem shows). An Audio or Group target is moved by levels alone.
    let of_kind = |target: &Option<CueId>, is: fn(&CueKind) -> bool| {
        (target.and_then(&target_of)).is_none_or(|t| t.cue().is_some_and(|c| is(&c.kind)))
    };
    let pictured = |target: &Option<CueId>| {
        of_kind(target, |k| {
            matches!(k, CueKind::Video { .. } | CueKind::Text { .. })
        })
    };
    // A path to follow is something to fade too; in Path mode one with fewer than two points
    // cannot be followed (QLab 5 shows such a Fade broken).
    // An input level is something to fade unless the target is a Group or a list, whose Fade moves
    // no input of the cues inside it.
    let inputs_moved =
        |target: &Option<CueId>| !(target.and_then(&target_of)).is_some_and(Target::holds_cues);
    // So is a rate of an Audio or Video target: a Fade cue moves no other's.
    let has_rate = |target: &Option<CueId>| {
        of_kind(target, |k| {
            matches!(k, CueKind::Audio { .. } | CueKind::Video { .. })
        })
    };
    // The ticked effects of its target's sound and picture, but for a target that can have none
    // of that sort (a Group or a list; a Text cue's sound), whose Fade passes over them as it does over
    // picture values. One openLab does not have moves nothing.
    let fade_target = match &cue.kind {
        CueKind::Fade { target, .. } if !aimed_at_patch => Some(target.and_then(&target_of)),
        _ => None,
    };
    let has_effects =
        |t: Target<'_>, list| (t.cue()).is_some_and(|c| c.kind.own_effects(list).is_some());
    let ticked = || {
        Medium::ALL.into_iter().flat_map(move |list| {
            let counts = fade_target.is_some_and(|t| t.is_none_or(|t| has_effects(t, list)));
            let own = counts.then(|| cue.kind.effects_in(list)).flatten();
            (own.into_iter().flat_map(|e| e.iter()))
                .filter(move |e| match list {
                    Medium::Sound => e.on,
                    Medium::Picture => e.faded().next().is_some(),
                })
                .map(move |e| (list, e))
        })
    };
    let effect_missing = fade_target.flatten().and_then(Target::cue).and_then(|t| {
        ticked()
            .find(|(list, e)| {
                (t.kind.own_effects(*list).and_then(|held| held.get(e.id)))
                    .is_none_or(|h| h.kind() != e.kind())
            })
            .map(|(list, e)| (list, e.id))
    });
    let nothing_to_fade = match &cue.kind {
        CueKind::Fade { patch_levels, .. } if aimed_at_patch => patch_levels.is_empty(),
        _ => matches!(&cue.kind, CueKind::Fade { levels, geometry, target, path, rate, .. }
        if levels.master_db.is_none()
            && levels.output_db.iter().all(Option::is_none)
            && levels.crosspoints.is_empty()
            && !(levels.input_db.iter().any(Option::is_some) && inputs_moved(target))
            && !((geometry.any() || path.on) && pictured(target))
            && !(rate.on && has_rate(target))
            && effect_missing.is_none()
            && ticked().all(|(_, e)| e.kind().is_none())),
    };
    let path_too_short = !aimed_at_patch
        && matches!(&cue.kind, CueKind::Fade { path, target, .. }
        if path.on && !path.followable() && pictured(target));
    (target.is_some()
        || new_target.is_some()
        || audio.is_some()
        || network.is_some()
        || midi.is_some()
        || video.is_some()
        || text.is_some()
        || timecode.is_some()
        || mic.is_some()
        || patch_target.is_some()
        || nothing_to_fade
        || effect_missing.is_some()
        || path_too_short)
        .then_some(Facts {
            target,
            new_target,
            audio,
            network,
            midi,
            video,
            text,
            timecode,
            mic,
            patch_target,
            nothing_to_fade,
            effect_missing,
            path_too_short,
            continue_in_timeline: false,
            crossfade: None,
        })
}
