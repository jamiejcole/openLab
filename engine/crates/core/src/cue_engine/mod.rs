// SPDX-License-Identifier: GPL-3.0-or-later

//! The cue engine: cue lifecycle, timing, continue modes, groups, GO and playheads.
//!
//! Pure and deterministic: [`CueEngine::handle`] takes the current workspace, one [`Input`] and
//! the sample time, and returns the [`Action`]s to carry out.

mod advance;
mod audition;
mod broken;
mod control;
mod cross_check;
mod crossfade;
mod edits;
mod effects;
mod event;
mod fade;
mod feedback;
mod find;
mod go;
mod group;
mod level;
mod list_start;
mod list_target;
mod live_levels;
mod live_values;
mod operations;
mod others;
mod patch_fade;
mod playhead;
mod playlist_mark;
mod preview;
mod preview_fade;
mod queue;
mod repeats;
mod revert;
mod rng;
mod run;
mod scrub;
mod scrub_fade;
mod second;
mod seek;
mod send;
mod shape;
mod shown;
mod slot_index;
mod slots;
mod tails;
mod time;
mod timers;
mod transport;
mod types;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

pub use audition::is_audition_run;
pub use event::PlayheadMove;
pub use level::{
    EDIT_RAMP_SECONDS, LevelParam, LevelRamp, curve_shape, db_to_gain, ramp_gain, ramp_value,
};
pub use list_start::MAX_CART_LOADS;
pub use list_target::{ListAct, ListActCame};
pub use patch_fade::{PatchParam, saved_patch_gain};
pub use preview::{PREVIEW_RUN_BASE, PREVIEW_STOP_FADE_SECONDS};
pub use queue::{CALL_WORK, CHAIN_WORK, FEW_TURNS};
pub use tails::TAIL_LIMIT_SECONDS;
pub use time::*;
pub use timers::{Timer, TimerProgress};
pub use transport::PANIC_CURVE;
pub use types::*;

use crate::cue::{Cue, CueKind, LevelLimits};
use crate::model::{CueId, CueListId, Workspace};

use audition::Route;
use operations::StopHow;
use playhead::Playhead;
use preview::{PanickedPreview, Preview};
use rng::SplitMix64;
use run::{Exit, GroupRun, Loaded, Phase, Run, Slot, Voice};

/// Runtime state of every cue and playhead of one workspace.
#[derive(Clone, Debug)]
pub struct CueEngine {
    /// The `now` of the last `handle` call: an earlier one means the clock went back.
    last_now: SampleTime,
    /// The volume limits last followed (`follow_limits`).
    limits: LevelLimits,
    config: EngineConfig,
    /// Ordered maps so every scan, and so the order of actions, is deterministic.
    slots: slots::Slots,
    playheads: BTreeMap<CueListId, Playhead>,
    last_go: Option<SampleTime>,
    /// When double-GO protection ends, while it is in force (reported as `GoProtection`).
    go_protect_until: Option<SampleTime>,
    next_run: u64,
    next_seq: u64,
    /// Random groups and shuffled playlists draw from this, seeded from the config.
    rng: SplitMix64,
    /// Each random group's round-robin cycle (QLab 5: memory lasts while the engine does).
    random_cycles: BTreeMap<CueId, group::RandomCycle>,
    /// Cues started since the engine began or since they were last reset (a Reset of the cue
    /// or of a group around it, Reset All): they show their second colour (QLab 5, manual
    /// p. 127). Runtime only, never saved: a reopened show starts with none.
    played: BTreeSet<CueId>,
    /// Each Playlist group's next child, as last reported (`playlist_mark.rs`).
    playlist_marks: BTreeMap<CueId, CueId>,
    /// The child each Playlist group is on, as the same pass finds it.
    playlist_currents: BTreeMap<CueId, CueId>,
    marks_near: playlist_mark::MarksNear,
    /// Output patches' live levels, set by Fade cues aimed at them (`patch_fade.rs`).
    patch_live: BTreeMap<crate::model::PatchId, patch_fade::PatchLive>,
    /// Ducks and boosts in force, by the cue doing them (`others.rs`).
    ducks: BTreeMap<CueId, others::Duck>,
    /// The number of the last change of any playhead.
    head_rev: u64,
    duck_order: others::DuckOrder,
    /// An edit may have changed every voice's duck.
    duck_all: bool,
    /// The playheads somebody moved in the last call, and who (`event.rs`).
    moved_by: BTreeMap<CueListId, PlayheadMove>,
    /// The cues the incoming event under way has started, or stopped by a list's second trigger
    /// (`event.rs`).
    event: Option<BTreeSet<CueId>>,
    /// Cues the last start of a cart left unloaded for want of room.
    cart_left: Option<(CueListId, usize)>,
    /// Those of cue lists started by a trigger, over the other lists (`list_start.rs`).
    list_ducks: BTreeMap<CueListId, others::Duck>,
    /// Some voice may play at a duck gain other than 1.0: `sync_ducks` has work while this is
    /// set or a duck is in force, and costs nothing otherwise.
    duck_live: bool,
    /// Stops of many cues under way (`with_ducks_held`), and the ducks that ended in them, to be
    /// undone at their end: `(sample, ramp frames)`.
    duck_held: u32,
    duck_owed: others::OwedDucks,
    /// Cues whose playing action's end was carried out ahead of its sample (the lookahead), with
    /// that sample, while it is still ahead, and the rate they play at: they are heard to there,
    /// so a Devamp fired meanwhile still finds its loop (`loop_left`). Not one that was being
    /// devamped.
    ended_ahead: BTreeMap<CueId, (SampleTime, Option<f64>)>,
    /// Groups whose run has fired its continue during the playhead's current visit (forgotten
    /// when they start again, are reset, or the playhead enters them any way but the GO on the
    /// group: `forget_continues`): the playhead leaving such a group from a child skips its
    /// continue targets, which have played; leaving a group that has no run and fired none, it
    /// stands on the cue right after it, so those targets are not lost (`playhead::after_go`).
    continued: BTreeSet<CueId>,
    /// Arm/Disarm cue changes made in this call (see `Action::SetArmed`).
    armed: BTreeMap<CueId, bool>,
    /// The same for the lists they are aimed at (`Action::SetListArmed`).
    armed_lists: BTreeMap<CueListId, bool>,
    /// Temporary targets set by Target cues, by the cue that acts on them (QLab 5 manual
    /// p. 686): runtime only, never in the model or the file; a reset of the cue or Reset All
    /// drops one, and a reopened show starts with none.
    temp_targets: BTreeMap<CueId, CueId>,
    /// Counts changes to `temp_targets`, so the binary knows what it primes ahead has moved.
    temp_target_changes: u64,
    /// Static problems (CUE-06) and what they are computed from.
    problems: broken::Problems,
    /// The cues last reported broken for a failure of their run ([`Self::broken_reason`]).
    told_failed: BTreeSet<CueId>,
    /// The panic fade under way: the sample it came on and the one it ends on.
    panic: Option<(SampleTime, SampleTime)>,
    /// `model_changed` was called (or the engine is new) since the last call: the next call
    /// follows the edits (stops deleted cues, moves playheads).
    /// Without it those passes are skipped unless the outline changed: see `model_changed`.
    model_dirty: bool,
    /// What each Fade cue's last run changed, for Revert Fade Action (`revert.rs`).
    reverts: BTreeMap<CueId, revert::FadeRevert>,
    /// Live fade preview: `Some` while it is on, with each Fade cue as last seen (`preview_fade.rs`).
    preview_seen: Option<BTreeMap<CueId, preview_fade::Seen>>,
    /// The workspace limits as the preview last saw them.
    preview_limits: Option<LevelLimits>,
    /// Points of 2D fades previewed lately, by their Network cue: they are sent at its rate.
    preview_points: BTreeMap<CueId, preview_fade::PointPreview>,
    /// Cues being previewed (see `preview.rs`); apart from the show's runs.
    previews: BTreeMap<CueId, Preview>,
    /// Groups being previewed and the audio cues inside them that their preview plays still.
    group_previews: BTreeMap<CueId, BTreeSet<CueId>>,
    /// Voices of previews fading out in the panic under way (see `preview.rs`).
    panicked_previews: Vec<PanickedPreview>,
    /// The group previews whose cues are among them, with those cues.
    panicked_groups: BTreeMap<CueId, BTreeSet<CueId>>,
    /// Cues the `PanicCue` presses of the batch under way set fading out in a panic (each
    /// `PanicCue` starts a new record; a `PanicCueInBatch` adds to it): see `press_panic`.
    batch_panicked: BTreeSet<CueId>,
    /// What ended runs' effects still sound, by the run (`tails.rs`).
    tails: BTreeMap<RunId, tails::Tail>,
    next_preview: u64,
    /// Nominal action lengths of Audio cues, from the binary (`Input::CueLengths`); a cue not
    /// here has none known.
    lengths: BTreeMap<CueId, SampleTime>,
    /// Cues whose length `Input::CueLengths` changed in this call: a playlist around one may be
    /// loaded past its span now (`sync_playlist_marks`).
    lengths_changed: Vec<CueId>,
    /// Cues loaded to a time in this call. Loading a loaded cue again reports no state change,
    /// yet a playlist's new load point may put it at or past its span, or back before it
    /// (`sync_playlist_marks`).
    loaded_now: Vec<CueId>,
    /// One pass of each Audio cue's trimmed range, from the binary (`Input::CuePassLengths`).
    pass_lengths: BTreeMap<CueId, SampleTime>,
    /// The lengths the cue list shows (`shown.rs`).
    shown: shown::Shown,
    /// How many such passes have run (a cost measure, see `model_syncs`).
    model_syncs: u64,
    /// Walks of the whole workspace made to follow edits (a cost measure, see
    /// `whole_show_passes`).
    whole_show_passes: u64,
    /// What waits for its turn (`queue.rs`).
    waiting: VecDeque<queue::Waiting>,
    /// The binary's clock as of the last call; the moments worked out may be behind it.
    clock: SampleTime,
    /// The moment under way: its sample, its input until that is given to the engines, whether this is
    /// the first call to work on it, and whether the auditions have a part in it.
    in_moment: bool,
    moment_at: SampleTime,
    input: Option<Input>,
    fresh: bool,
    with_auditions: bool,
    /// What this engine has not applied yet of the moment's input.
    todo: Option<Input>,
    /// What the moment has done so far, not handed out yet.
    held: Vec<Action>,
    /// The inputs with a stop in them that were given, and handed out; whether what is under way or held is
    /// one; the stops of everything not handed out yet; the moment under way is of one.
    stops_given: u64,
    stops_done: u64,
    stop_under_way: bool,
    /// How many inputs that ask for something were given ([`CueEngine::asks`]), which of them the last moment
    /// begun is of, and whether that is still under way or held.
    asks_given: u64,
    ask: Option<u64>,
    ask_left: bool,
    stops_of_all: usize,
    /// How many of them are worked out and not handed out yet.
    stops_over: usize,
    stops_all: bool,
    /// The last call handed out what a moment did.
    worked_out: bool,
    /// The deadline the last tick went through, and when.
    gone_through: Option<(SampleTime, SampleTime)>,
    how: queue::How,
    /// The edits playlist marks have still to follow.
    marks_edit: Option<playlist_mark::MarksEdit>,
    /// The cues the moment has reported a change of so far.
    reported: Vec<CueId>,
    /// The last call left something for the next.
    behind: bool,
    /// This one has done its share and leaves the rest.
    short: bool,
    /// How much a call does, and what the last one has done.
    call_work: usize,
    spent: usize,
    /// The work of the moment under way.
    chain_work: usize,
    /// When what is carried out from what waited was asked for.
    pressed: Option<SampleTime>,
    /// A person at another computer sent the input that is carried out, and the one that comes.
    guest: bool,
    guest_input: bool,
    /// Whose starts come round again at one sample, and what has been done there (`repeats.rs`).
    repeats: repeats::Repeats,
    /// What the starts and loads of whole lists by cues of the last call came to, for the show log.
    list_acts: Vec<ListAct>,
    /// How many cues a cart may load, and as an audition (`set_cart_room`).
    cart_room: list_target::CartRoom,
    audition_cart_room: usize,
    /// The outline every call checks for a missed `model_changed` (see `shape.rs`).
    shape: shape::Shape,
    /// The edit cross-check (see [`CueEngine::set_edit_cross_check`]); `None` when off.
    cross_check: Option<cross_check::CrossCheck>,
    /// The engine that runs the auditions, from the first one on (`audition.rs`).
    auditions: Option<Box<CueEngine>>,
    /// Set in that engine only.
    side: Option<audition::Side>,
    /// The cue an audition's GO starts in the call under way.
    begun: Option<CueId>,
    /// The operator's GO that start is of, until it is known what came of it.
    audition_go: Option<(CueListId, CueId)>,
    /// The cues this engine has started in the call under way, and the Fade cues whose action it
    /// has: what a cue's audition gives way to, also when the run is over at once.
    started: Vec<CueId>,
    faded: Vec<CueId>,
}

/// One `handle` call's inputs and outputs.
struct Ctx<'w> {
    ws: &'w Workspace,
    now: SampleTime,
    /// Deadlines up to here are carried out in this call.
    horizon: SampleTime,
    out: Vec<Action>,
    /// Runtimes that ended since groups last looked: `(the group the run started in, at, how)`.
    vacated: Vec<(Option<CueId>, SampleTime, Exit)>,
}

impl<'w> Ctx<'w> {
    /// For what starts no cue.
    fn bare(ws: &'w Workspace, now: SampleTime) -> Self {
        Self {
            ws,
            now,
            horizon: now,
            out: Vec::new(),
            vacated: Vec::new(),
        }
    }

    fn warn(&mut self, warning: EngineWarning) {
        self.out.push(Action::Warning(warning));
    }

    fn secs(&self, seconds: f64, config: &EngineConfig) -> SampleTime {
        seconds_to_samples(seconds, config.sample_rate())
    }
}

impl CueEngine {
    /// An engine with every cue idle. Playheads appear on the first `handle` call.
    pub fn new(config: EngineConfig) -> Self {
        Self {
            config,
            slots: slots::Slots::default(),
            playheads: BTreeMap::new(),
            last_go: None,
            go_protect_until: None,
            next_run: 1,
            next_seq: 0,
            rng: SplitMix64::new(config.seed()),
            random_cycles: BTreeMap::new(),
            played: BTreeSet::new(),
            playlist_marks: BTreeMap::new(),
            playlist_currents: BTreeMap::new(),
            marks_near: playlist_mark::MarksNear::default(),
            patch_live: BTreeMap::new(),
            ducks: BTreeMap::new(),
            head_rev: config.heads_from,
            moved_by: BTreeMap::new(),
            event: None,
            cart_left: None,
            list_ducks: BTreeMap::new(),
            duck_live: false,
            duck_held: 0,
            duck_owed: others::OwedDucks::default(),
            duck_order: others::DuckOrder::new(),
            duck_all: false,
            ended_ahead: BTreeMap::new(),
            told_failed: BTreeSet::new(),
            continued: BTreeSet::new(),
            armed: BTreeMap::new(),
            armed_lists: BTreeMap::new(),
            list_acts: Vec::new(),
            cart_room: list_target::CartRoom::default(),
            audition_cart_room: MAX_CART_LOADS,
            temp_targets: BTreeMap::new(),
            temp_target_changes: 0,
            problems: broken::Problems::default(),
            panic: None,
            model_dirty: true,
            reverts: BTreeMap::new(),
            preview_seen: None,
            preview_limits: None,
            preview_points: BTreeMap::new(),
            previews: BTreeMap::new(),
            group_previews: BTreeMap::new(),
            panicked_previews: Vec::new(),
            panicked_groups: BTreeMap::new(),
            batch_panicked: BTreeSet::new(),
            tails: BTreeMap::new(),
            next_preview: 0,
            last_now: 0,
            limits: LevelLimits::default(),
            lengths: BTreeMap::new(),
            lengths_changed: Vec::new(),
            loaded_now: Vec::new(),
            pass_lengths: BTreeMap::new(),
            shown: shown::Shown::default(),
            model_syncs: 0,
            whole_show_passes: 0,
            waiting: VecDeque::new(),
            behind: false,
            short: false,
            clock: 0,
            in_moment: false,
            moment_at: 0,
            input: None,
            fresh: false,
            with_auditions: false,
            todo: None,
            held: Vec::new(),
            stops_given: 0,
            stops_done: 0,
            stop_under_way: false,
            asks_given: 0,
            ask: None,
            ask_left: false,
            stops_of_all: 0,
            stops_over: 0,
            stops_all: false,
            worked_out: false,
            gone_through: None,
            how: queue::How::Moment,
            marks_edit: None,
            reported: Vec::new(),
            guest_input: false,
            call_work: CALL_WORK,
            spent: 0,
            chain_work: 0,
            pressed: None,
            guest: false,
            repeats: repeats::Repeats::default(),
            shape: shape::Shape::default(),
            // Debug builds count the edits nobody signalled, so tests find a missed signal; the
            // check only counts, so behaviour is that of a release build.
            cross_check: cfg!(debug_assertions).then(cross_check::CrossCheck::default),
            auditions: None,
            side: None,
            begun: None,
            audition_go: None,
            started: Vec::new(),
            faded: Vec::new(),
        }
    }

    /// Turns the edit cross-check on or off (on by default in debug builds, off in release).
    /// With it, every `handle` call compares the workspace with the one the last call saw and
    /// the problem cache with a full rebuild, and counts a difference nobody signalled in
    /// [`Self::unsignalled_model_changes`]. It never follows or repairs what it finds: the
    /// engine acts exactly as without it (the actions of every call are the same), only the
    /// count differs. It costs a whole-workspace comparison and rebuild per call, so it is for
    /// tests and debug builds.
    pub fn set_edit_cross_check(&mut self, on: bool) {
        self.cross_check = on.then(cross_check::CrossCheck::default);
    }

    pub fn config(&self) -> &EngineConfig {
        &self.config
    }

    /// Changes the lookahead between calls (the binary's device came back with another block
    /// size). Commands already committed keep their samples (each run remembers the latest it
    /// committed); the next call commits deadlines in `now .. now + lookahead`. At most one
    /// second, as in [`EngineConfig::new`]; on error nothing changes.
    pub fn set_lookahead(&mut self, lookahead: SampleTime) -> Result<(), EngineConfigError> {
        self.config = EngineConfig::new(
            self.config.sample_rate().get(),
            lookahead,
            self.config.seed(),
        )?;
        Ok(())
    }

    /// Tells the engine the workspace changed (any edit, undo or redo, relink, an applied
    /// `SetArmed`, a newly opened workspace): the next `handle` call follows the edits (stops
    /// deleted cues, moves playheads) and rebuilds the static problems.
    /// The binary calls it after every change (by construction: a doc's workspace is written
    /// only through a guard that signals, its `control/model.rs`). Every other call skips those
    /// whole-workspace passes unless the workspace's outline changed (`shape.rs`: then the miss is counted and
    /// the passes run), so a missed signal inside a cue or group leaves them out of date until
    /// the next signal; what could then refuse or drop a cue is guarded where it happens (a cue
    /// about to be refused for its problems is rechecked, a
    /// GO whose playhead cue is gone resyncs that list) and counted in
    /// [`Self::unsignalled_model_changes`]. Debug and release builds act alike; the edit
    /// cross-check (debug builds) only counts any other miss.
    pub fn model_changed(&mut self) {
        self.model_dirty = true;
        self.mark_problems_dirty();
        if let Some(auditions) = self.awake_mut() {
            auditions.model_changed();
        }
    }

    /// [`Self::model_changed`] for an edit that changed only the cues `footprint` names (a
    /// command, undo or redo: `Command::footprint`): the static problems are brought up
    /// to date for those cues and the cues that depend on them (targets, group membership), not
    /// for the whole workspace, so an edit costs what it touched (NFR-24). The footprint must
    /// name every cue the edit added, removed, moved or changed; a change to patches, cue lists
    /// or anything it does not name needs `model_changed`. A missed cue is counted as an
    /// unsignalled change by the edit cross-check and when a refused cue is rechecked, as for a
    /// missed `model_changed`. Equal to `model_changed` in every observable way (property-tested).
    pub fn model_changed_cues(&mut self, footprint: &crate::changes::Footprint) {
        self.model_dirty = true;
        self.mark_problems_changed(footprint);
        if let Some(auditions) = self.awake_mut() {
            auditions.model_changed_cues(footprint);
        }
    }

    /// How many times the whole-workspace passes triggered by [`Self::model_changed`] have run
    /// (a cost measure: a call with nothing signalled adds none).
    pub fn model_syncs(&self) -> u64 {
        self.model_syncs
    }

    /// How many times following edits walked the whole workspace: counting its cues, reading a
    /// list's positions for its playhead, collecting the cue ids present. The engine's
    /// cue index answers these, so an edit told with `model_changed_cues` adds none; a full
    /// rebuild (`model_changed`, a newly opened workspace) and an index that cannot be trusted
    /// (duplicate ids) do.
    pub fn whole_show_passes(&self) -> u64 {
        self.whole_show_passes
    }

    /// Applies one input at scheduling time `now` (the earliest sample a command can still hit).
    /// `ws` is the current workspace; edits since the last call are taken into account first.
    pub fn handle(&mut self, ws: &Workspace, input: Input, now: SampleTime) -> Vec<Action> {
        self.call(ws, input, now)
    }

    /// One call of this engine's own runs: the show's, or the auditions'.
    fn run(&mut self, ws: &Workspace, input: Input, now: SampleTime) -> Vec<Action> {
        self.started.clear();
        self.faded.clear();
        self.begin_part(now);
        if now < self.last_now {
            self.clock_went_back(now);
        }
        self.last_now = now;
        self.ended_ahead.retain(|_, (end, _)| *end > now);
        // Whole-tree passes (following edits) only after `model_changed`, so a
        // Tick on a big show costs nothing extra. Without the signal the workspace's outline is
        // compared and, if it changed, the change is counted and followed as if signalled. The
        // same in every build: the edit cross-check (debug builds) only counts.
        let signalled = std::mem::take(&mut self.model_dirty);
        let counted_at_start = self.unsignalled_model_changes();
        let outline_changed = !signalled && !self.shape.matches(ws);
        if outline_changed {
            if self.unsignalled_model_changes() == self.shape.unsignalled() {
                self.note_unsignalled();
            }
            self.mark_problems_dirty();
        }
        let follow_edits = signalled || outline_changed;
        if signalled {
            self.model_syncs = self.model_syncs.saturating_add(1);
        }
        let mut cx = Ctx {
            ws,
            now,
            horizon: self.config.horizon(now),
            out: Vec::new(),
            vacated: Vec::new(),
        };
        // The auditions' engine is told the show's (`prepare`).
        // In the middle of a moment the binary has not been told yet.
        if self.side.is_none() && (self.fresh || !self.in_moment) {
            self.sync_armed();
        }
        // Over, or the clock went back (a device restart): a panic fade on the old clock is not
        // under way on the new one.
        if self
            .panic
            .is_some_and(|(start, end)| now >= end || now < start)
        {
            self.panic = None;
        }
        // Their fades have ended (or the clock went back): a later Panic has nothing to cut.
        if self.panic.is_none() {
            self.end_panicked_previews(true, &mut cx);
        }
        if follow_edits && self.side.is_none() {
            // Several edits in one moment: all are looked at.
            self.marks_edit = Some(match self.marks_edit {
                None => self.marks_edit_before_sync(),
                Some(_) => playlist_mark::MarksEdit::All,
            });
        }
        // Before the runtimes follow the edits, so a deleted cue loses its problems while its
        // runtime still gives its state, and reports idle once. Only does work after
        // `model_changed`.
        self.sync_problems(&mut cx);
        if follow_edits {
            self.repeats.forget_loads();
            self.sync_model(&mut cx);
            self.place_ducks(ws);
            self.duck_all = true;
            if self.side.is_none() {
                self.sync_playheads(&mut cx);
            }
            self.shape.record(ws, self.unsignalled_model_changes());
            self.follow_duration_edits(&mut cx);
            self.follow_crossfades(&mut cx);
        }
        self.yield_to_show(&mut cx);
        if self.how == queue::How::Moment {
            self.advance(&mut cx);
        }
        // After the deadlines due in this call: a fade ending in it has let go of its levels,
        // so an edit of one is not left to it.
        if follow_edits {
            let tightened = self.follow_limits(&mut cx);
            self.follow_level_edits(tightened, &mut cx);
            self.follow_waiting_edits(&mut cx);
            self.follow_patch_edits(&mut cx);
            self.follow_fade_preview(&mut cx);
        }
        self.send_preview_points(&mut cx);
        if let Some(begin) = self.side.as_mut().and_then(|s| s.begin.take()) {
            self.begin(begin, &mut cx);
        }
        let input = match self.how {
            queue::How::Moment => self.todo.take().unwrap_or(input),
            _ => input,
        };
        self.take(input, &mut cx);
        if self.how != queue::How::Aside {
            self.advance(&mut cx);
            self.settle_groups(&mut cx);
        }
        if self.how != queue::How::Aside && !self.short {
            self.end_moment(&mut cx);
        } else {
            if self.side.is_none() {
                self.note_reported(&cx);
            }
        }
        self.end_part(&cx);
        let out = cx.out;
        self.cross_check_edits(ws, signalled, counted_at_start);
        out
    }

    /// A caller's clock went back. The engine's never does (it keeps one mixer and count across a
    /// device reopen), so this guards the API: samples dated on the old clock mean nothing on the
    /// new one, and must not hold back what is dated from now on.
    fn clock_went_back(&mut self, now: SampleTime) {
        self.ended_ahead.clear();
        // Protection dated on the old clock ends at the next call.
        if self.go_protect_until.is_some() {
            self.go_protect_until = Some(now);
        }
        let mut walk = self.slots.walk(|_, _| true);
        while let Some((_, slot)) = walk.next() {
            let Slot::Active(run) = slot else { continue };
            run.committed = run.committed.min(now);
            run.paused_on_old_clock |= run.paused_at.is_some_and(|at| at > now);
            if let Some(blend) = run.blend.as_mut() {
                blend.clock_went_back(now);
            }
            for level in run.levels.values_mut() {
                level.start = level.start.min(now);
            }
        }
        for point in self.preview_points.values_mut() {
            point.next = point.next.min(now);
        }
        let limit = self.tail_limit(now);
        for tail in self.tails.values_mut() {
            tail.committed = tail.committed.min(now);
            tail.ends = tail.ends.min(limit);
        }
        self.patch_clock_went_back(now);
    }

    /// What is told of all a moment did, once it is worked out.
    fn end_moment(&mut self, cx: &mut Ctx) {
        self.sync_ducks(cx);
        if self.side.is_none() {
            let edit = self.marks_edit.take();
            self.sync_playlist_marks(edit, cx);
        } else {
            // Marks, and what they go by, are the show's.
            self.skip_marks();
            self.forget_failed(cx.ws);
        }
        // Last: whatever this moment went on to do, its protection is judged on its horizon.
        self.end_go_protection(cx);
    }

    /// Safety net: ends groups left running with no busy child (see `sweep_groups`) and carries
    /// out what that triggers. Each round ends at least one group's action, so this ends; the guard is a second line of defence.
    fn settle_groups(&mut self, cx: &mut Ctx) {
        let mut guard = self.slots.len().saturating_add(1);
        while guard > 0 && !self.short && self.sweep_groups(cx) {
            guard -= 1;
            self.drain(cx);
            self.advance(cx);
        }
    }

    /// When double-GO protection ends, while it is in force.
    pub fn go_protection_ends(&self) -> Option<SampleTime> {
        self.go_protect_until
    }

    /// The earliest sample the control loop must wake for: [`CueEngine::next_deadline`] or the end
    /// of double-GO protection (which no cue owns).
    pub fn next_wake(&self) -> Option<SampleTime> {
        let behind = self.is_behind().then_some(self.last_now);
        (self.next_deadline().into_iter())
            .chain(behind)
            .chain(self.go_protect_until)
            .min()
    }

    /// The earliest sample at which a timer of a cue expires or a tail is over, if any.
    pub fn next_deadline(&self) -> Option<SampleTime> {
        (self.slots.next_deadline().into_iter())
            .map(|(at, _)| at)
            .chain(self.next_preview_end())
            .chain(self.next_preview_point())
            .chain(self.next_tail_end())
            .chain(self.awake().and_then(Self::next_deadline))
            .min()
    }

    /// Whether what is kept of all runs together (their deadlines in order, which run in which group,
    /// ...) is what a look at each of them gives: the reference, for tests.
    pub fn runs_match(&self) -> bool {
        self.slots.index_matches() && self.awake().is_none_or(Self::runs_match)
    }

    /// Whether a `Tick` at `now` has a deadline to carry out: the control loop's wake rule. A
    /// deadline is due once it falls inside the call's window (`..now + lookahead`, end excluded,
    /// and always `now` itself, so with lookahead 0 a deadline at `now` is due at `now`).
    pub fn is_due(&self, now: SampleTime) -> bool {
        self.next_wake()
            .is_some_and(|d| d <= self.config.horizon(now))
    }

    /// The cue's reported state: its runtime's, else `broken` if it has static problems or is a
    /// group with a descendant shown with problems (QLab 5), else idle. In the show only: an
    /// audition's is [`Self::audition_state`], what a client draws [`Self::shown_state`].
    pub fn state(&self, cue: CueId) -> CueState {
        match self.slots.get(&cue) {
            Some(slot) => slot.state(),
            None if self.shows_problems(cue) || self.has_broken_descendant(cue) => CueState::Broken,
            None => CueState::Idle,
        }
    }

    /// Whether any cue is doing something (pre-waiting through stopping; `CueState::is_active`), in
    /// the show or as an audition.
    /// Cheap: only cues with a runtime are looked at.
    pub fn has_active_cues(&self) -> bool {
        self.slots.values().any(|slot| slot.state().is_active())
            || self.awake().is_some_and(Self::has_active_cues)
    }

    /// How many cues have a runtime, in the show or as an audition: what a trigger costs grows
    /// with it.
    pub fn runs(&self) -> usize {
        (self.slots.len()).saturating_add(self.awake().map_or(0, Self::runs))
    }

    /// Every cue that is not idle in the show, in id order.
    pub fn cue_states(&self) -> impl Iterator<Item = (CueId, CueState)> + '_ {
        let mut all: BTreeMap<CueId, CueState> = self
            .slots
            .iter()
            .map(|(id, slot)| (*id, slot.state()))
            .collect();
        let groups = self.problems_below();
        for id in self.cues_with_problems().chain(groups) {
            all.entry(id).or_insert(CueState::Broken);
        }
        all.into_iter()
    }

    /// Every cue that has been started since the engine began or since it was last reset, in id
    /// order: the cues whose row shows its second colour. `Action::PlayedChanged` reports each
    /// change.
    pub fn played(&self) -> impl Iterator<Item = CueId> + '_ {
        self.played.iter().copied()
    }

    /// Whether the cue is paused, including a cue that broke while paused (its state reads
    /// `broken`, but its timers are frozen until it is resumed).
    pub fn is_paused(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(run)) if run.paused_at.is_some())
    }

    /// Each loaded cue standing inside its action (loaded to a time past its pre-wait), with
    /// how far into its action it stands, in id order: what its row shows until it starts. A
    /// cue loaded by a seek stands at a point of its file instead, which the binary knows.
    pub fn loaded_offsets(&self) -> impl Iterator<Item = (CueId, SampleTime)> + '_ {
        self.slots.iter().filter_map(|(id, slot)| match slot {
            Slot::Loaded(l) if l.action_offset > 0 => Some((*id, l.action_offset)),
            _ => None,
        })
    }

    /// How long the sequence that starts at `cue` lasts, seconds: its pre-waits and actions as
    /// a run would time them through its auto-continue and auto-follow chain (what a negative
    /// load time counts back from). `None` when unknown or endless, or for an unknown cue.
    pub fn sequence_span(&self, ws: &Workspace, cue: CueId) -> Option<f64> {
        let cx = Ctx::bare(ws, 0);
        self.sequence(cue, &cx).end.map(|end| self.seconds(end))
    }

    /// The Audio cue's nominal action length as the binary last told it (`Input::CueLengths`).
    pub fn nominal_length(&self, cue: CueId) -> Option<SampleTime> {
        self.lengths.get(&cue).copied()
    }

    /// Whether the cue is a playlist group halted by a child that broke while playing, still in
    /// its action (QLab check Q2: it runs on to that child's nominal end with no busy child).
    pub fn is_halted(&self, cue: CueId) -> bool {
        matches!(
            self.slots.run(&cue),
            Some(Run {
                group: Some(GroupRun { halt: Some(_), .. }),
                phase: Phase::Action { .. },
                ..
            })
        )
    }

    /// Why a cue broke while it ran, if it did (static problems: `problems`).
    pub fn broken_reason(&self, cue: CueId) -> Option<BrokenReason> {
        match self.slots.get(&cue)? {
            Slot::Broken(reason) => Some(*reason),
            Slot::Active(run) => run.broken,
            Slot::Loaded(_) | Slot::Lost(_) => None,
        }
    }

    /// Whether something keeps the cue from playing: a failure of its run, or a static problem that
    /// does not let it play ([`CueProblem::lets_play`]). A cue may read `broken` without.
    pub fn cannot_play(&self, cue: CueId) -> bool {
        self.broken_reason(cue).is_some() || self.problems(cue).iter().any(|p| !p.lets_play())
    }

    /// Why a cue shows `state`, as the clients get it: the run-time failure of a broken cue
    /// (`broken_reason`), and `DeviceLost` for a cue its device's loss left paused. `None`
    /// otherwise (static problems come as `problems`).
    pub fn state_reason(&self, cue: CueId, state: CueState) -> Option<BrokenReason> {
        match state {
            CueState::Broken => self.broken_reason(cue),
            CueState::Paused if self.shows_audition(cue) => None,
            CueState::Paused => self.is_lost(cue).then_some(BrokenReason::DeviceLost),
            _ => None,
        }
    }

    /// Whether the cue shows paused because its output device was lost while it played: it
    /// owns no run or voice, and only a resume, stop, reset or new start clears it.
    pub fn is_lost(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Lost(_)))
    }

    /// The show's run of a cue that is loaded or running (an audition's: [`Self::audition_runs`]).
    /// A broken cue (at run time, or started broken)
    /// owns no voice and so has none.
    pub fn run_of(&self, cue: CueId) -> Option<RunId> {
        match self.slots.get(&cue)? {
            Slot::Loaded(loaded) => Some(loaded.run),
            Slot::Active(run) if !run.is_broken() => Some(run.run),
            Slot::Active(_) | Slot::Broken(_) | Slot::Lost(_) => None,
        }
    }

    /// Whether `run` of `cue` still has its action's sound ahead or under way: loaded, or not
    /// broken and before or in its action with a voice (paused included), or the cue's preview.
    /// A run whose action this engine has ended (on its known length, perhaps dated a lookahead
    /// ahead) has none: what its voice still plays is the tail of an ended action.
    pub fn runs_action(&self, cue: CueId, run: RunId) -> bool {
        let holder = self.holder(run);
        let shown = match holder.slots.get(&cue) {
            Some(Slot::Loaded(loaded)) => loaded.run == run,
            Some(Slot::Active(r)) => {
                r.run == run
                    && !r.is_broken()
                    && r.phase != Phase::Done
                    && !(matches!(r.phase, Phase::Action { .. }) && r.voice == Voice::None)
            }
            Some(Slot::Broken(_) | Slot::Lost(_)) | None => false,
        };
        shown || holder.preview_run(cue) == Some(run)
    }

    /// The list's playhead: the standing-by cue's id, `None` past the end or for an empty list.
    pub fn playhead(&self, list: CueListId) -> Option<CueId> {
        self.playheads.get(&list)?.cue
    }

    /// The standing-by cue of a list (CL-06), looked up in `ws`.
    pub fn standing_by<'w>(&self, ws: &'w Workspace, list: CueListId) -> Option<&'w Cue> {
        let id = self.playhead(list)?;
        let cues = &ws.cue_lists.iter().find(|l| l.id == list)?.cues;
        let path = playhead::locate(cues, id)?;
        let &(level, index) = path.last()?;
        level.get(index)
    }

    /// The cues of a list the playhead can stand on, in order: every cue, depth-first.
    pub fn playhead_positions(ws: &Workspace, list: CueListId) -> Vec<CueId> {
        ws.cue_lists
            .iter()
            .find(|l| l.id == list)
            .map(|l| playhead::positions(&l.cues))
            .unwrap_or_default()
    }

    fn apply(&mut self, input: Input, cx: &mut Ctx) {
        // Some inputs change lengths and problems.
        self.repeats.forget_loads();
        match input {
            Input::Tick => {}
            Input::Go { list } => {
                self.moved_by.insert(list, self.mover());
                self.go(list, Route::Show, cx);
            }
            Input::GoFrom { list, cue } => self.go_from(list, cue, Route::Show, cx),
            Input::AuditionGo { list } => {
                self.moved_by.insert(list, self.mover());
                self.go(list, Route::Audition(cx.ws.settings.audition), cx);
            }
            Input::AuditionGoFrom { list, cue } => {
                self.go_from(list, cue, Route::Audition(cx.ws.settings.audition), cx);
            }
            // They reach the auditions' engine as a start and a preview (`handle_both`).
            Input::AuditionStart { .. } | Input::AuditionPreview { .. } => {}
            Input::InShow(input) => self.apply(*input, cx),
            Input::Start { cue } => {
                if self.known(cue, cx) {
                    self.start(cue, cx.now, self.new_route(), cx);
                }
            }
            Input::PlaylistSkip { cue, back } => {
                if self.known(cue, cx) {
                    self.skip_asked(cue, back, cx);
                }
            }
            Input::PlaylistGo { cue, child } => {
                if self.known(cue, cx) && self.known(child, cx) {
                    self.playlist_go(cue, child, cx);
                }
            }
            Input::TriggerReleased { cue } => {
                if self.known(cue, cx) {
                    self.trigger_released(cue, cx);
                }
            }
            Input::EventBegins => self.event = Some(BTreeSet::new()),
            Input::EventEnds => self.event = None,
            Input::StartList { list, room } => self.start_list(list, room, cx),
            Input::ListTriggerReleased { list } => self.list_trigger_released(list, cx),
            Input::Stop { cue, fade_out } => {
                if self.known(cue, cx) {
                    let how = fade_out.map_or(StopHow::Ring, StopHow::Fade);
                    self.stop_tree(cue, how, cx);
                }
            }
            // As one after another, in one call: what every call looks at once (each running
            // cue's timers) is looked at once for all of them.
            Input::Each { inputs } => {
                for input in inputs {
                    self.apply(input, cx);
                    self.drain(cx);
                }
            }
            Input::HardStop { cue } => {
                if self.known(cue, cx) {
                    self.stop_tree(cue, StopHow::Cut, cx);
                }
            }
            Input::Pause { cue } => {
                if self.known(cue, cx) {
                    self.pause_tree(cue, cx);
                }
            }
            Input::Resume { cue } => {
                if self.known(cue, cx) {
                    self.resume_tree(cue, cx.now, cx);
                }
            }
            Input::Load { cue, time } => {
                if self.known(cue, cx) {
                    let time = self.load_time(cue, time, cx);
                    self.load_tree(cue, time, true, self.new_route(), cx);
                }
            }
            Input::Seek { cue, position } => self.seek(cue, position, cx),
            Input::Scrub { cue, to, of } => self.scrub(cue, to, of, cx),
            Input::Reset { cue } => {
                if self.known(cue, cx) {
                    self.reset_tree(cue, cx);
                }
            }
            Input::PlayheadNext { list } => self.navigate(list, cx, Playhead::next),
            Input::PlayheadPrevious { list } => self.navigate(list, cx, Playhead::previous),
            Input::PlayheadSequence { list, down } => {
                if let Some(cue) = self.sequence_step(cx.ws, list, down) {
                    self.set_playhead(list, cue, cx);
                }
            }
            Input::SetPlayhead { list, cue } => self.set_playhead(list, cue, cx),
            Input::SetPlayheadByNumber { list, number } => {
                self.set_playhead_by_number(list, number, cx)
            }
            Input::GoToList { list } => self.operator_goes_to(list, cx),
            Input::ActionEnded { cue, run, at } => self.action_ended(cue, run, at, cx),
            Input::TailBegan { cue, run, at } => self.tail_began(cue, run, at, cx),
            Input::TailEnded { cue, run, at } => self.tail_ended(cue, run, at, cx),
            Input::ActionLength { cue, run, frames } => self.action_length(cue, run, frames),
            Input::ActionLengthUnknown { cue, run } => self.action_length_unknown(cue, run),
            Input::CueLengths { lengths } => {
                let mut changed = Vec::new();
                for (cue, length) in lengths {
                    let old = match length {
                        Some(frames) => self.lengths.insert(cue, frames),
                        None => self.lengths.remove(&cue),
                    };
                    if old != length {
                        self.shown.dirty.insert(cue);
                        self.lengths_changed.push(cue);
                        changed.push(cue);
                    }
                }
                self.judge_lengths(&changed, cx);
                self.aim_again(&changed, cx);
                self.follow_group_ends(&changed, cx);
            }
            Input::CuePassLengths { lengths } => {
                for (cue, length) in lengths {
                    let old = match length {
                        Some(frames) => self.pass_lengths.insert(cue, frames),
                        None => self.pass_lengths.remove(&cue),
                    };
                    if old != length {
                        self.shown.dirty.insert(cue);
                    }
                }
            }
            Input::SliceProblems { cues } => self.slice_problems(cues, cx),
            Input::ActionFailed { cue, run, reason } => {
                self.action_failed(cue, run, reason, false, cx);
            }
            Input::StartFailed { cue, run, reason } => {
                self.action_failed(cue, run, reason, true, cx);
            }
            Input::AuditionRefused { cue, run, why } => self.audition_refused(cue, run, why, cx),
            Input::DevampScheduled { cue, run, at } => self.devamp_scheduled(cue, run, at, cx),
            Input::DevampIgnored { cue, run } => self.devamp_ignored(cue, run, cx),
            Input::DeviceMoved { cue, run } => self.device_moved(cue, run, false, cx),
            Input::PlanEdited { cue, run } => self.device_moved(cue, run, true, cx),
            Input::Preview { cue } => self.preview(cue, self.new_route(), cx),
            Input::StopPreview { cue } => self.stop_previews(cue, false, cx),
            Input::Panic { over } => self.panic(over, cx),
            Input::StopAll => self.stop_all(StopHow::Ring, cx),
            Input::HardStopAll => self.stop_all(StopHow::Cut, cx),
            Input::ResetAll => self.reset_all(cx),
            Input::RevertFade { cue } => {
                if self.known(cue, cx) {
                    self.revert_fade(cue, cx);
                }
            }
            Input::SetLive { cue, values } => {
                if self.known(cue, cx) {
                    self.set_live(cue, &values, cx);
                }
            }
            Input::PanicCue { cue } => {
                self.batch_panicked.clear();
                if self.known(cue, cx) {
                    self.press_panic(cue, cx);
                }
            }
            Input::PanicCueInBatch { cue } => {
                if self.known(cue, cx) {
                    self.press_panic(cue, cx);
                }
            }
            Input::PauseAll => self.pause_all(cx),
            Input::ResumeAll => self.resume_all(cx),
            Input::MediaStatus { media, status } => {
                self.availability(vec![(media, status)], Vec::new(), cx);
            }
            Input::PatchStatus { patch, resolution } => {
                self.availability(Vec::new(), vec![(patch, resolution)], cx);
            }
            Input::Availability { media, patches } => {
                self.availability(media, patches, cx);
            }
            Input::MediaSound { media } => self.media_sound(media, cx),
            Input::FontStatus { fonts } => self.font_status(fonts, cx),
            Input::MidiOutputs { devices } => self.midi_outputs(devices, cx),
            Input::InputStatus { patch, resolution } => self.input_status(patch, resolution, cx),
            Input::DeviceLost => self.device_lost(cx),
        }
    }

    /// The cue `id` in the workspace, by the index that follows its edits: a stop or start of very
    /// many cues must not walk the whole show for each.
    pub(super) fn cue_in<'w>(&self, ws: &'w Workspace, id: CueId) -> Option<&'w Cue> {
        (self.problems.tree().locate(ws, id)).or_else(|| ws.find_cue(id))
    }

    fn known(&self, cue: CueId, cx: &mut Ctx) -> bool {
        let known = self.cue_in(cx.ws, cue).is_some();
        if !known {
            cx.warn(EngineWarning::UnknownCue { cue });
        }
        known
    }
}

/// Sends what is needed to stop and free a slot's voice at once; `ring`: its effects go on until
/// they have died away.
fn release(cue: CueId, slot: &Slot, ring: bool, cx: &mut Ctx) {
    match slot {
        Slot::Loaded(Loaded {
            run, voice: true, ..
        }) => cx.out.push(Action::UnloadVoice { cue, run: *run }),
        Slot::Active(run) => match run.voice {
            Voice::Started { at, .. } => cx.out.push(Action::StopVoice {
                cue,
                run: run.run,
                // Never before a command already committed for the voice.
                at: cx.now.max(at).max(run.committed),
                fade: None,
                ring,
            }),
            Voice::Loaded => cx.out.push(Action::UnloadVoice { cue, run: run.run }),
            Voice::None => {}
        },
        Slot::Loaded(_) | Slot::Broken(_) | Slot::Lost(_) => {}
    }
}

/// Whether `cue` is an armed Devamp cue that starts its next cue when the loop is left; that
/// replaces its own continue mode (and counts as a continue for the playhead).
pub(super) fn starts_next_on_devamp(cue: &Cue, armed: bool) -> bool {
    armed
        && matches!(
            cue.kind,
            CueKind::Devamp {
                start_next_cue: true,
                ..
            }
        )
}

fn collect_ids(cues: &[Cue], ids: &mut HashSet<CueId>) {
    ids.extend(crate::tree::descendants(cues).map(|c| c.id));
}
