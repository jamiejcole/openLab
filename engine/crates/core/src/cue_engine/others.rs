// SPDX-License-Identifier: GPL-3.0-or-later

//! What a cue does to the other cues when its action starts (QLab 5 Triggers tab, manual
//! pp. 129-130): "fade and stop others", and "duck or boost others" while it runs.
//!
//! The duck is carried by its own per-voice gain stage in the mixer (`Action::DuckVoice`), so it
//! multiplies whatever the cue's levels, a level edit or a Fade cue do: those land relative to
//! it, and a new voice (a new run, after a Panic too) starts with no duck at all.

use std::collections::BTreeSet;

use crate::cue::{FadeSpec, LevelLimits, MAX_DB, OthersScope, SILENCE_DB};
use crate::fade_curve::RampCurve;
use crate::model::{CueId, CueListId, Workspace};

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
    /// The list its cue is in, where it is in `DuckOrder`.
    list: Option<usize>,
}

impl Duck {
    pub(super) fn new(db: f64, frames: SampleTime) -> Self {
        Self {
            db,
            frames,
            list: None,
        }
    }
}

/// The ducks of cues in force by list, the lowest first: the one that applies to a voice is found
/// without a look at all of them.
pub(super) type DuckOrder = BTreeSet<(usize, i64, CueId)>;

/// `db` as an integer of the same order.
fn order_of(db: f64) -> i64 {
    let bits = db.to_bits() as i64;
    bits ^ (((bits >> 63) as u64) >> 1) as i64
}

/// Ducks that began or ended on one sample, whose ramps are still to be sent (`settle_ducks`).
#[derive(Clone, Debug, Default)]
pub(super) struct OwedDucks {
    at: SampleTime,
    /// Those that began.
    cues: BTreeSet<CueId>,
    lists: BTreeSet<CueListId>,
    /// How long the last one that ended takes to go.
    ended: Option<SampleTime>,
}

impl OwedDucks {
    fn is_empty(&self) -> bool {
        self.cues.is_empty() && self.lists.is_empty() && self.ended.is_none()
    }
}

/// Whose duck a voice is under.
#[derive(Clone, Copy, PartialEq)]
enum DuckBy {
    Cue(CueId),
    List(CueListId),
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
        self.owe_ducks(at, cx);
        self.set_duck(cue, Duck::new(d.db, frames), cx.ws);
        self.duck_owed.cues.insert(cue);
    }

    /// A list's duck, over the cues of every other list, begins on `at`.
    pub(super) fn start_list_duck(
        &mut self,
        list: CueListId,
        duck: Duck,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        self.owe_ducks(at, cx);
        self.list_ducks.insert(list, duck);
        self.duck_owed.lists.insert(list);
    }

    fn set_duck(&mut self, cue: CueId, mut duck: Duck, ws: &Workspace) {
        self.end_duck(cue);
        duck.list = self.place_of(ws, cue).map(|p| p.0);
        if let Some(list) = duck.list
            && !duck.db.is_nan()
        {
            self.duck_order.insert((list, order_of(duck.db), cue));
        }
        self.ducks.insert(cue, duck);
    }

    fn end_duck(&mut self, cue: CueId) -> Option<Duck> {
        let duck = self.ducks.remove(&cue)?;
        if let Some(list) = duck.list {
            self.duck_order.remove(&(list, order_of(duck.db), cue));
        }
        Some(duck)
    }

    /// The cues may have moved to other lists.
    pub(super) fn place_ducks(&mut self, ws: &Workspace) {
        for (cue, duck) in self.ducks.clone() {
            self.set_duck(cue, duck, ws);
        }
    }

    /// The ramps of ducks that begin or end on `at` are worked out for all of them at once: with the
    /// next that do on another sample, or with the moment. Inside a stop of many cues
    /// (`with_ducks_held`) not before its end, so every voice going away has its fade first, whatever
    /// the cues' order.
    fn owe_ducks(&mut self, at: SampleTime, cx: &mut Ctx) {
        if self.duck_owed.at != at && self.duck_held == 0 {
            self.settle_ducks(cx);
        }
        self.duck_owed.at = at;
    }

    /// After a state change of `cue` on `at`: a duck it was doing that has ended (its action
    /// ended, it stopped, broke or was removed) is undone over its own time from `at`.
    pub(super) fn end_duck_if_over(&mut self, cue: CueId, at: SampleTime, cx: &mut Ctx) {
        if self.ducks.contains_key(&cue) && !self.ducking(cue) {
            self.owe_ducks(at, cx);
            self.duck_owed.ended = self.end_duck(cue).map(|d| d.frames);
        }
    }

    /// Runs `f`, a stop of many cues (Panic, Stop All, a cue's own panic, a stop of a cue and
    /// what is inside it, fade and stop others, a lost device), with the undoing of ducks that end
    /// in it put off.
    pub(super) fn with_ducks_held(&mut self, cx: &mut Ctx, f: impl FnOnce(&mut Self, &mut Ctx)) {
        self.duck_held = self.duck_held.saturating_add(1);
        f(self, cx);
        self.duck_held = self.duck_held.saturating_sub(1);
    }

    /// Once a moment, after everything else: what its ducks come to is sent, a duck whose cue ended without a state report (a
    /// deleted cue) is undone, and a voice whose boost no longer fits under the maximum (an edit
    /// or a Fade raised its master) is brought down within the edit ramp (the mixer's `DuckCap`
    /// keeps every sample under the maximum meanwhile). Nothing to do, and nothing looked at past
    /// two fields, while no cue ducks.
    pub(super) fn sync_ducks(&mut self, cx: &mut Ctx) {
        if self.ducks.is_empty()
            && self.list_ducks.is_empty()
            && !self.duck_live
            && self.duck_owed.is_empty()
        {
            return;
        }
        self.note_ducked();
        let look = std::mem::take(&mut self.duck_look);
        let all = std::mem::take(&mut self.duck_all);
        let gone = |cue: &&CueId| self.ducks.contains_key(*cue) && !self.ducking(**cue);
        let over: Vec<CueId> = match all {
            true => self.ducks.keys().filter(gone).copied().collect(),
            false => look.iter().filter(gone).copied().collect(),
        };
        let now = cx.now;
        for cue in over {
            self.owe_ducks(now, cx);
            self.duck_owed.ended = self.end_duck(cue).map(|d| d.frames);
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
            self.owe_ducks(now, cx);
            self.duck_owed.ended = self.list_ducks.remove(&list).map(|d| d.frames);
        }
        if !self.duck_owed.is_empty() || all {
            if self.duck_owed.is_empty() {
                self.duck_owed.at = now;
            }
            return self.settle_ducks(cx);
        }
        // No duck has begun or ended: only a voice that has changed itself may need another boost.
        let ramps: Vec<_> = (look.iter())
            .filter_map(|cue| Some((*cue, self.duck_ramp(*cue, &OwedDucks::default(), cx)?)))
            .collect();
        self.send_ducks(ramps, now, cx);
        if self.ducks.is_empty() && self.list_ducks.is_empty() {
            self.duck_live = self.any_ducked();
        }
    }

    /// What the ducks and boosts of the other cues of its list, and of other lists, come to for a
    /// voice of `cue`, in dB, and whose applies. They do not add, the lowest applies (measured in
    /// QLab 5: a second -12 dB duck beside a -12 dB one changes nothing; a -20 dB one takes the level
    /// to -20). So a duck wins over any boost, and of two boosts the smaller applies. Neither a cue's
    /// own duck counts nor that of a group around it.
    fn duck_on(&self, cue: CueId, ws: &Workspace) -> Option<(f64, DuckBy)> {
        let (list, groups) = self.place_of(ws, cue)?;
        let first = CueId(uuid::Uuid::nil());
        let by_cue = (self.duck_order.range((list, i64::MIN, first)..))
            .take_while(|(of, _, _)| *of == list)
            .map(|(_, _, by)| *by)
            .find(|by| *by != cue && !groups.contains(by))
            .and_then(|by| Some((self.ducks.get(&by)?.db, DuckBy::Cue(by))));
        let by_list = (self.list_ducks.iter())
            .filter(|(by, d)| {
                !d.db.is_nan()
                    && ws.cue_lists.get(list).is_some_and(|l| l.id != **by)
                    && ws.cue_lists.iter().any(|l| l.id == **by)
            })
            .map(|(by, d)| (d.db, DuckBy::List(*by)));
        by_cue
            .into_iter()
            .chain(by_list)
            .reduce(|a, b| if b.0 < a.0 { b } else { a })
    }

    /// Notes whose ducks the part of a moment that is done may have changed.
    pub(super) fn note_ducked(&mut self) {
        if self.duck_live || !self.ducks.is_empty() || !self.list_ducks.is_empty() {
            self.duck_look.extend(self.slots.changes(0));
        }
    }

    /// The gain the ducks in force make of the voice of `cue`, and over how long, where that is not
    /// what it plays at: over the time of the one that applies if it began now (`owed`), else of the
    /// last that ended, else the edit ramp's. `None` too for one fading out to a stop or in a panic: it
    /// is left as it is (`hold_duck` stopped its duck where it was), so a duck coming off never brings
    /// up a sound that is going away.
    fn duck_ramp(&self, cue: CueId, owed: &OwedDucks, cx: &Ctx) -> Option<(f32, SampleTime)> {
        let Some(Slot::Active(run)) = self.slots.get(&cue) else {
            return None;
        };
        if !matches!(run.voice, Voice::Started { .. })
            || run.stop_end.is_some()
            || run.panicked
            || run.is_broken()
        {
            return None;
        }
        let limits = cx.ws.settings.limits();
        // Where it is matters to a duck only: the last one going costs no lookups.
        let none = self.ducks.is_empty() && self.list_ducks.is_empty();
        let on = (!none).then(|| self.duck_on(cue, cx.ws)).flatten();
        let gain = duck_gain(on.map_or(0.0, |d| d.0), master_of(run), limits);
        // A boost also follows a new maximum (its cap moves with it).
        if gain == run.duck.to && (gain <= 1.0 || level::db_to_gain(limits.max_db) == run.duck.cap)
        {
            return None;
        }
        let began = on.and_then(|(_, by)| match by {
            DuckBy::Cue(by) if owed.cues.contains(&by) => self.ducks.get(&by),
            DuckBy::List(by) if owed.lists.contains(&by) => self.list_ducks.get(&by),
            _ => None,
        });
        let frames = (began.map(|d| d.frames).or(owed.ended))
            .unwrap_or_else(|| level::edit_frames(self.config.sample_rate().get()));
        Some((gain, frames))
    }

    fn send_ducks(&mut self, ramps: Vec<(CueId, (f32, SampleTime))>, at: SampleTime, cx: &mut Ctx) {
        let cap = level::db_to_gain(cx.ws.settings.output_max_db);
        let rate = self.config.sample_rate().get();
        for (cue, (gain, frames)) in ramps {
            if let Some(Slot::Active(run)) = self.slots.get_mut(&cue) {
                send_duck(cue, run, at, gain, frames, rate, cap, cx);
            }
        }
    }

    /// Sends every playing audio voice whose duck gain is not what the ducks in force make it a
    /// ramp to it from the sample they changed on (never before a command already committed for it).
    fn settle_ducks(&mut self, cx: &mut Ctx) {
        let owed = std::mem::take(&mut self.duck_owed);
        self.slots.look(self.slots.len());
        let ramps: Vec<_> = (self.slots.keys())
            .filter_map(|cue| Some((*cue, self.duck_ramp(*cue, &owed, cx)?)))
            .collect();
        self.send_ducks(ramps, owed.at, cx);
        self.duck_live = self.any_ducked();
    }

    fn any_ducked(&self) -> bool {
        (self.slots.values()).any(|slot| matches!(slot, Slot::Active(run) if run.duck.to != 1.0))
    }

    /// A voice just started for `cue`: while a duck is in force it starts at its duck (on its
    /// start sample, so nothing of it is heard unducked).
    pub(super) fn duck_new_voice(&mut self, cue: CueId, cx: &mut Ctx) {
        if self.ducks.is_empty() && self.list_ducks.is_empty() {
            return;
        }
        let limits = cx.ws.settings.limits();
        let db = self.duck_on(cue, cx.ws).map_or(0.0, |d| d.0);
        let Some(Slot::Active(run)) = self.slots.get(&cue) else {
            return;
        };
        let gain = duck_gain(db, master_of(run), limits);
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
        self.warn_others_in_show(cue, settings.scope, cx);
        let targets = self.others_of(model, ws);
        self.slots.look(self.slots.len());
        if let Some((list, around)) = self.place_of(ws, cue)
            && let Some((act, whom)) = Self::others_act(ws, settings.scope, list, &around)
        {
            self.act_again(act, whom, Some(cue), ws);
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
