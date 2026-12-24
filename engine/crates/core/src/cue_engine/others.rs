// SPDX-License-Identifier: GPL-3.0-or-later

//! What a cue does to the other cues when its action starts (QLab 5 Triggers tab, manual
//! pp. 129-130): "fade and stop others", and "duck or boost others" while it runs.
//!
//! The duck is carried by its own per-voice gain stage in the mixer (`Action::DuckVoice`), so it
//! multiplies whatever the cue's levels, a level edit or a Fade cue do: those land relative to
//! it, and a new voice (a new run, after a Panic too) starts with no duck at all.

use std::collections::HashSet;

use crate::cue::{FadeSpec, LevelLimits, MAX_DB, OthersScope, SILENCE_DB};
use crate::fade_curve::RampCurve;
use crate::model::{CueId, CueListId};

use super::group::descendants;
use super::level::{self, LevelParam, db_to_gain};
use super::operations::StopHow;
use super::run::{DuckLevel, Phase, Run, Slot, Voice};
use super::time::SampleTime;
use super::transport::PANIC_CURVE;
use super::types::Action;
use super::{Ctx, CueEngine};

/// A duck or boost in force: the cue doing it is in its action.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Duck {
    /// The change in dB, as set when its action started.
    db: f64,
    /// The ramp to it and back, in samples.
    frames: SampleTime,
}

impl Duck {
    pub(super) fn new(db: f64, frames: SampleTime) -> Self {
        Self { db, frames }
    }
}

/// Whose duck: the cue (with what is inside it) or list that is not ducked itself, and the lists it
/// reaches.
enum DuckScope {
    /// A cue's: the other cues of list `list`.
    Cue { list: usize, cue: CueId },
    /// A list's: the cues of every list but this one.
    List(usize),
}

impl DuckScope {
    /// Whether it reaches `cue`, in list `list` and inside `groups`.
    fn reaches(&self, cue: CueId, list: usize, groups: &[CueId]) -> bool {
        match self {
            Self::Cue { list: l, cue: by } => *l == list && *by != cue && !groups.contains(by),
            Self::List(l) => *l != list,
        }
    }
}

/// Whether "fade and stop others" stops a cue in this state: a loaded cue is unloaded at once
/// (QLab 5.6.5, measured); a cue left paused by a lost device is cleared, as a paused cue is
/// stopped; one already on its way out keeps its own fade.
pub(super) fn can_be_stopped(slot: &Slot) -> bool {
    match slot {
        Slot::Loaded(_) | Slot::Lost(_) => true,
        Slot::Active(run) => !(run.stop_end.is_some() || run.is_group_stopping() || run.panicked),
        Slot::Broken(_) => false,
    }
}

/// The duck stage gain a voice plays at under the duck or boost `db` that applies: silence at or
/// below [`SILENCE_DB`]; a boost only as far as keeps its master fader at the workspace maximum
/// (`master` is the loudest its master is at or moving to, linear), so no boost takes a fader
/// past what the workspace allows.
fn duck_gain(db: f64, master: f32, limits: LevelLimits) -> f32 {
    if db == 0.0 || db.is_nan() {
        return 1.0;
    }
    if db <= SILENCE_DB {
        return 0.0;
    }
    let db = if db > 0.0 {
        let master_db = if master > 0.0 {
            20.0 * f64::from(master).log10()
        } else {
            SILENCE_DB
        };
        db.min((limits.max_db - master_db).max(0.0)).min(MAX_DB)
    } else {
        db
    };
    db_to_gain(db)
}

/// What several ducks and boosts in force at once come to, in dB: they do not add, the lowest
/// applies (measured in QLab 5: a second -12 dB duck beside a -12 dB one changes nothing; a
/// -20 dB one takes the level to -20). So a duck wins over any boost, and of two boosts the
/// smaller applies. `None` when there is none.
fn combined_db(dbs: impl Iterator<Item = f64>) -> Option<f64> {
    dbs.filter(|d| !d.is_nan()).reduce(f64::min)
}

/// The loudest the run's master fader is at or moving to (linear): what its voice was given,
/// and both ends of a Fade moving it.
fn master_of(run: &Run) -> f32 {
    let given = run
        .given
        .as_ref()
        .and_then(|g| g.played.get(&LevelParam::Master))
        .map_or(1.0, |p| p.0);
    run.levels
        .get(&LevelParam::Master)
        .map_or(given, |l| given.max(l.from).max(l.to))
}

/// Sends `run`'s voice a duck ramp to `gain` over `frames` from `at` (dated no earlier than what
/// is committed for it) and records what the mixer makes of it. `cap` is the workspace maximum
/// (linear).
#[expect(
    clippy::too_many_arguments,
    reason = "one call shape for the three senders"
)]
fn send_duck(
    cue: CueId,
    run: &mut Run,
    at: SampleTime,
    gain: f32,
    frames: SampleTime,
    rate: u32,
    cap: f32,
    cx: &mut Ctx,
) {
    let Voice::Started {
        at: started, first, ..
    } = run.voice
    else {
        return;
    };
    let at = run.commit(at.max(started));
    let from = run.duck.value(at);
    // A 0-frame ramp is the de-zipper's length (at once on the start sample); the mixer's duck
    // stage moves evenly in dB whatever its length.
    let (heard, _) = level::heard(at, frames, &RampCurve::LINEAR, first, rate);
    run.duck = DuckLevel {
        from,
        to: gain,
        start: at,
        frames: heard,
        cap,
    };
    cx.out.push(Action::DuckVoice {
        cue,
        run: run.run,
        at,
        gain,
        frames,
        cap,
    });
}

/// A voice starting to fade out (a stop with a fade, a panic) on `at`: its duck stage stays where
/// it is from there, so a duck still coming off cannot bring up a sound that is going away.
pub(super) fn hold_duck(cue: CueId, run: &mut Run, at: SampleTime, rate: u32, cx: &mut Ctx) {
    if run.duck.moving(at) {
        let here = run.duck.value(at);
        let cap = level::db_to_gain(cx.ws.settings.output_max_db);
        send_duck(cue, run, at, here, 0, rate, cap, cx);
    }
}

/// Whether a cue inside `groups` is in `scope` of one whose nearest group is `parent`.
pub(super) fn in_scope(
    scope: OthersScope,
    same_list: bool,
    parent: Option<CueId>,
    groups: &[CueId],
) -> bool {
    match scope {
        OthersScope::All => true,
        OthersScope::List => same_list,
        // A peer is another cue at the cue's own level, or anything inside one.
        OthersScope::Peers => same_list && parent.is_none_or(|p| groups.contains(&p)),
    }
}

impl CueEngine {
    /// Whether `cue` is ducking now: its run is in its action and not broken (paused, or fading
    /// out to a stop, it still is).
    fn ducking(&self, cue: CueId) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(run))
            if matches!(run.phase, Phase::Action { .. }) && !run.is_broken())
    }

    /// `cue`'s action started on `at` with "duck or boost others" on.
    pub(super) fn start_duck(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        let Some(model) = self.cue_in(cx.ws, cue) else {
            return;
        };
        let d = model.duck_others;
        self.warn_others_in_show(cue, OthersScope::List, cx);
        let frames = cx.secs(d.duration, &self.config);
        self.ducks.insert(cue, Duck { db: d.db, frames });
        self.apply_ducks(at, frames, cx);
    }

    /// After a state change of `cue` on `at`: a duck it was doing that has ended (its action
    /// ended, it stopped, broke or was removed) is undone over its own time from `at`. Inside a
    /// stop of many cues (`with_ducks_held`) the undoing waits for its end, so every voice going
    /// away has its fade first, whatever the cues' order.
    pub(super) fn end_duck_if_over(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        if self.ducks.contains_key(&cue)
            && !self.ducking(cue)
            && let Some(d) = self.ducks.remove(&cue)
        {
            if self.duck_held > 0 {
                self.duck_owed.push((at, d.frames));
            } else {
                self.apply_ducks(at, d.frames, cx);
            }
        }
    }

    /// Runs `f`, a stop of many cues (Panic, Stop All, a cue's own panic, a stop of a cue and
    /// what is inside it, fade and stop others, a lost device), with the undoing of ducks that end
    /// in it put off to its end.
    pub(super) fn with_ducks_held(&mut self, cx: &mut Ctx, f: impl FnOnce(&mut Self, &mut Ctx)) {
        self.duck_held = self.duck_held.saturating_add(1);
        f(self, cx);
        self.duck_held = self.duck_held.saturating_sub(1);
        if self.duck_held == 0 {
            for (at, frames) in std::mem::take(&mut self.duck_owed) {
                self.apply_ducks(at, frames, cx);
            }
        }
    }

    /// Once per call, after everything else: a duck whose cue ended without a state report (a
    /// deleted cue) is undone, and a voice whose boost no longer fits under the maximum (an edit
    /// or a Fade raised its master) is brought down within the edit ramp (the mixer's `DuckCap`
    /// keeps every sample under the maximum meanwhile). Nothing to do, and nothing looked at past
    /// two fields, while no cue ducks.
    ///
    /// While no duck, limit or cue's place (`edited`) has changed since every voice was last given its
    /// gain, only the voices that changed in this call are looked at: each of the reports that follow
    /// a start of very many voices is a call.
    pub(super) fn sync_ducks(&mut self, edited: bool, cx: &mut Ctx) {
        if self.ducks.is_empty() && self.list_ducks.is_empty() && !self.duck_live {
            return;
        }
        let over: Vec<CueId> = self
            .ducks
            .keys()
            .copied()
            .filter(|c| !self.ducking(*c))
            .collect();
        let now = cx.now;
        for cue in over {
            if let Some(d) = self.ducks.remove(&cue) {
                self.apply_ducks(now, d.frames, cx);
            }
        }
        // A list's lasts until none of its cues is active (or the list is gone), looked at once the
        // call is done: a cue that follows another in it does not let the duck go between them.
        let over: Vec<CueListId> = self
            .list_ducks
            .keys()
            .copied()
            .filter(|id| {
                !(cx.ws.cue_lists.iter())
                    .any(|l| l.id == *id && self.list_active(l, true, None, cx.ws))
            })
            .collect();
        for list in over {
            if let Some(d) = self.list_ducks.remove(&list) {
                self.apply_ducks(now, d.frames, cx);
            }
        }
        let frames = level::edit_frames(self.config.sample_rate().get());
        if edited || self.duck_limits != cx.ws.settings.limits() {
            return self.apply_ducks(now, frames, cx);
        }
        let changed = self.slots.news().iter().copied().collect();
        self.duck_live |= self.apply_ducks_to(changed, now, frames, cx);
    }

    /// The duck gain the voice of `cue` should play at, from the ducks of the other cues of its
    /// list (`combined_db`), as `duck_gain` puts it.
    fn duck_for(
        &self,
        cue: CueId,
        (list, groups): &(usize, Vec<CueId>),
        ducks: &[(DuckScope, f64)],
        run: &Run,
        limits: LevelLimits,
    ) -> f32 {
        let db = combined_db(
            ducks
                .iter()
                .filter(|(scope, _)| scope.reaches(cue, *list, groups))
                .map(|(_, db)| *db),
        )
        .unwrap_or(0.0);
        duck_gain(db, master_of(run), limits)
    }

    /// The ducks in force, each with the cues it reaches.
    fn duck_scopes(&self, cx: &Ctx) -> Vec<(DuckScope, f64)> {
        let ws = cx.ws;
        let lists = self.list_ducks.iter().filter_map(|(list, d)| {
            let at = ws.cue_lists.iter().position(|l| l.id == *list)?;
            Some((DuckScope::List(at), d.db))
        });
        self.ducks
            .iter()
            .filter_map(|(cue, d)| {
                let list = self.list_at(ws, *cue)?;
                Some((DuckScope::Cue { list, cue: *cue }, d.db))
            })
            .chain(lists)
            .collect()
    }

    /// Sends every playing audio voice whose duck gain is not what the ducks in force make it a
    /// ramp to it over `frames` from `at` (never before a command already committed for it).
    /// Voices fading out to a stop or in a panic are left as they are (`hold_duck` stopped their
    /// duck where it was), so a duck coming off never brings up a sound that is going away.
    pub(super) fn apply_ducks(&mut self, at: SampleTime, frames: SampleTime, cx: &mut Ctx) {
        self.duck_limits = cx.ws.settings.limits();
        let all = self.slots.keys().copied().collect();
        self.duck_live = self.apply_ducks_to(all, at, frames, cx);
    }

    /// [`Self::apply_ducks`] for the cues `these`, in id order. Returns whether one of them plays, or
    /// should, at a duck gain other than 1.0.
    fn apply_ducks_to(
        &mut self,
        these: Vec<CueId>,
        at: SampleTime,
        frames: SampleTime,
        cx: &mut Ctx,
    ) -> bool {
        let scopes = self.duck_scopes(cx);
        let limits = cx.ws.settings.limits();
        let cap = level::db_to_gain(limits.max_db);
        let rate = self.config.sample_rate().get();
        let ws = cx.ws;
        let mut wanted: Vec<(CueId, f32)> = Vec::new();
        let mut live = false;
        for id in these {
            let Some(Slot::Active(run)) = self.slots.get(&id) else {
                continue;
            };
            if !matches!(run.voice, Voice::Started { .. })
                || run.stop_end.is_some()
                || run.panicked
                || run.is_broken()
            {
                live |= run.duck.to != 1.0;
                continue;
            }
            let gain = match self.place_of(ws, id) {
                Some(place) => self.duck_for(id, &place, &scopes, run, limits),
                None => 1.0,
            };
            live |= gain != 1.0;
            // A boost also follows a new maximum (its cap moves with it).
            if gain != run.duck.to || (gain > 1.0 && cap != run.duck.cap) {
                wanted.push((id, gain));
            }
        }
        for (cue, gain) in wanted {
            if let Some(Slot::Active(run)) = self.slots.get_mut(&cue) {
                send_duck(cue, run, at, gain, frames, rate, cap, cx);
            }
        }
        live
    }

    /// A voice just started for `cue`: while a duck is in force it starts at its duck (on its
    /// start sample, so nothing of it is heard unducked).
    pub(super) fn duck_new_voice(&mut self, cue: CueId, cx: &mut Ctx) {
        if self.ducks.is_empty() && self.list_ducks.is_empty() {
            return;
        }
        let scopes = self.duck_scopes(cx);
        let limits = cx.ws.settings.limits();
        let Some(place) = self.place_of(cx.ws, cue) else {
            return;
        };
        let Some(Slot::Active(run)) = self.slots.get(&cue) else {
            return;
        };
        let gain = self.duck_for(cue, &place, &scopes, run, limits);
        let rate = self.config.sample_rate().get();
        let Some(Slot::Active(run)) = self.slots.get_mut(&cue) else {
            return;
        };
        let Voice::Started { at, .. } = run.voice else {
            return;
        };
        if gain != run.duck.to {
            self.duck_live |= gain != 1.0;
            let cap = level::db_to_gain(limits.max_db);
            send_duck(cue, run, at, gain, 0, rate, cap, cx);
        }
    }

    /// `cue`'s action has started with "fade and stop others" on: every other cue in its scope
    /// that is active fades out over the set time and stops, children before their groups, with
    /// the Stop operation (a playing voice fades; a paused, pre-waiting or post-waiting cue, or
    /// one without a voice, stops at once; a group waits for its children); a loaded cue is
    /// unloaded at once. Measured in QLab 5.6.5 for paused, loaded, pre-waiting and playing cues.
    /// The cue itself, the groups around it and the cues inside it are not "others"; a cue
    /// already fading out (a stop with a fade, a panic) keeps its own fade.
    pub(super) fn fade_and_stop_others(&mut self, cue: CueId, cx: &mut Ctx) {
        let ws = cx.ws;
        let Some(model) = self.cue_in(ws, cue) else {
            return;
        };
        let settings = model.fade_and_stop_others;
        let Some((own_list, around)) = self.place_of(ws, cue) else {
            return;
        };
        self.warn_others_in_show(cue, settings.scope, cx);
        let mut mine: HashSet<CueId> = descendants(model).into_iter().collect();
        mine.insert(cue);
        mine.extend(around.iter().copied());
        let parent = around.first().copied();
        // (depth, cue) of every loaded or active cue in scope; only those can be stopped, so the
        // scan costs the cues that hold a slot, not the show.
        let mut targets: Vec<(usize, CueId)> = Vec::new();
        for (id, slot) in self.slots.iter() {
            if mine.contains(id) || !can_be_stopped(slot) {
                continue;
            }
            let Some((list, groups)) = self.place_of(ws, *id) else {
                continue;
            };
            if in_scope(settings.scope, list == own_list, parent, &groups) {
                targets.push((groups.len(), *id));
            }
        }
        self.fade_out_and_stop(targets, settings.duration, cx);
    }

    /// Fades out and stops `targets`, each with how deep in groups it is, over `duration` seconds.
    pub(super) fn fade_out_and_stop(
        &mut self,
        mut targets: Vec<(usize, CueId)>,
        duration: f64,
        cx: &mut Ctx,
    ) {
        // Deepest first: children before the groups around them.
        targets.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let fade = FadeSpec {
            duration,
            curve: PANIC_CURVE,
        };
        self.with_ducks_held(cx, |e, cx| {
            for (_, id) in targets {
                e.stop_one(id, StopHow::Fade(fade), cx);
            }
        });
    }
}
