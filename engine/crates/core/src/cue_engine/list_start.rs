// SPDX-License-Identifier: GPL-3.0-or-later

//! Starting a cue list or cart itself, by its triggers or a `start` naming it (QLab 5 manual
//! pp. 134, 137): a list gets a GO, a cart has its cues loaded, each with the options the list
//! keeps beside its triggers. A GO aimed at the list by the operator is not a start of it: none
//! of those options stands between GO and the show.

use std::collections::BTreeSet;

use crate::cue::{Cue, CueKind, DuckOthers, GroupMode, SecondTrigger};
use crate::model::{CueId, CueList, CueListId, Workspace};
use crate::tree;

use super::audition::Route;
use super::control::DevampOrder;
use super::operations::{StartPath, StopHow};
use super::others::Duck;
use super::run::Slot;
use super::time::SampleTime;
use super::types::{Action, EngineWarning, GoIgnoredReason};
use super::{Ctx, CueEngine};
use crate::cue::DevampMode;

/// Most cues that stand loaded, in all open shows together, after a start of a cart. A loaded cue holds an
/// open stream (or picture), of which the engine has a fixed number, and a GO that finds none
/// fails: a cart of 225 cues must not take them all.
pub const MAX_CART_LOADS: usize = 64;

impl CueEngine {
    /// A start of the list or cart itself. `room`: the most cues a cart may load now.
    pub(super) fn start_list(&mut self, list: CueListId, room: usize, cx: &mut Ctx) {
        let Some(model) = cx.ws.cue_lists.iter().find(|l| l.id == list) else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        if !model.is_cart() {
            return self.list_go(None, model, cx.now, cx);
        }
        // A load plays nothing, so it has no others to stop or duck.
        if !self.list_second_trigger_by(None, model, cx.now, cx) && self.is_list_armed(model) {
            // It may have waited: others can have taken the room since.
            let room = match self.pressed {
                Some(_) => room.min(self.cart_room.room),
                None => room,
            };
            let (_, left) = self.load_cart(model, room, 0.0, Route::Show, cx);
            self.cart_left = (left > 0).then_some((list, left));
        }
    }

    /// The second trigger of a start of the list, by Start cue `by` or its own trigger or name, if
    /// one of its cues is active; `true` when that is all the start does.
    pub(super) fn list_second_trigger_by(
        &mut self,
        by: Option<CueId>,
        list: &CueList,
        at: SampleTime,
        cx: &mut Ctx,
    ) -> bool {
        let option = list.settings.second_trigger.effective(&CueKind::Memo);
        if option == SecondTrigger::Nothing || !self.list_active(list, false, by, cx.ws) {
            return false;
        }
        // The stop and the start of a restart are one: a repeat of the press just made must
        // not do the first without the second.
        if option == SecondTrigger::HardStopAndRestart
            && by.is_none()
            && self.list_double_go(list.id, cx)
        {
            cx.out.push(Action::GoIgnored {
                list: list.id,
                reason: GoIgnoredReason::DoubleGo,
            });
            return true;
        }
        self.as_of(at, cx, |e, cx| {
            let active = e.active_in(list, true, cx.ws).collect();
            e.list_second_trigger(list, option, by, active, cx);
        });
        option != SecondTrigger::HardStopAndRestart
    }

    /// The key that started the list went up: its second-trigger option, if it is set for the
    /// release and a cue of the list is active (paused included), as a cue's.
    pub(super) fn list_trigger_released(&mut self, list: CueListId, cx: &mut Ctx) {
        let Some(model) = cx.ws.cue_lists.iter().find(|l| l.id == list) else {
            return;
        };
        let settings = &model.settings;
        let option = settings.second_trigger.effective(&CueKind::Memo);
        if !settings.second_trigger_on_release || option == SecondTrigger::Nothing {
            return;
        }
        let active: Vec<_> = self.active_in(model, true, cx.ws).collect();
        if active.is_empty() {
            return;
        }
        if option == SecondTrigger::HardStopAndRestart {
            // With no protection against a repeat: the press this ends is the GO just made.
            self.list_second_trigger(model, option, None, active, cx);
            if self.is_list_armed(model)
                && !model.is_cart()
                && let Err(reason) = self.go_on(list, cx.now, Route::Show, cx)
            {
                cx.out.push(Action::GoIgnored { list, reason });
            }
            return;
        }
        self.list_second_trigger(model, option, None, active, cx);
    }

    /// Whether a GO on `cue` starts or resumes an action: its own, or one of the cues its continues
    /// lead to. Not so for a skipped, disarmed or broken cue, a group with none inside that would
    /// play, or a cue under way whose second trigger only stops it or does nothing.
    pub(super) fn go_plays(&self, cue: CueId, cx: &Ctx) -> bool {
        self.sequence(cue, cx).cues.iter().any(|(id, _)| {
            self.cue_in(cx.ws, *id).is_some_and(|c| {
                self.starts_action(c)
                    && (c.children().is_empty() && !matches!(c.kind, CueKind::Group { .. })
                        || tree::descendants(c.children()).any(|child| {
                            !matches!(child.kind, CueKind::Group { .. })
                                && self.starts_action(child)
                        }))
            })
        })
    }

    fn starts_action(&self, cue: &Cue) -> bool {
        let goes = match self.start_path(cue) {
            StartPath::Fresh | StartPath::Resume => true,
            StartPath::Trigger(option) => matches!(
                option,
                SecondTrigger::HardStopAndRestart
                    | SecondTrigger::PlayNext
                    | SecondTrigger::PlayPrevious
            ),
            StartPath::Refused | StartPath::Skipped => false,
        };
        goes && self.is_armed(cue) && !self.has_problems(cue.id)
    }

    /// Whether a GO on `list` came less than `min_go_interval` ago. Only GOs on the list itself
    /// count: a trigger of one list never waits for a GO on another, nor for another list's
    /// trigger on the same key or the same second.
    pub(super) fn list_double_go(&self, list: CueListId, cx: &Ctx) -> bool {
        let interval = cx.secs(cx.ws.settings.min_go_interval, &self.config);
        let now = self.pressed(cx);
        self.playheads
            .get(&list)
            .and_then(|p| p.last_go)
            .is_some_and(|last| now >= last && now - last < interval)
    }

    /// Whether a cue of the list is active as a cue's second trigger counts it: not broken, not
    /// fading out in a panic, and paused only if `paused` says so. Start cue `by`, and a group that
    /// runs because it does, are not what plays in its own list.
    pub(super) fn list_active(
        &self,
        list: &CueList,
        paused: bool,
        by: Option<CueId>,
        ws: &Workspace,
    ) -> bool {
        let mut acting: Vec<CueId> = by.into_iter().collect();
        acting.extend(
            (by.and_then(|by| self.place_of(ws, by)))
                .into_iter()
                .flat_map(|p| p.1),
        );
        self.active_in(list, paused, ws)
            .any(|(cue, _)| !acting.contains(&cue))
    }

    /// The cues of the list that run ([`Self::cue_runs`]), each with the groups around it. By what
    /// has a runtime, not by the list: a GO on it may be one of many at a sample.
    fn active_in<'a>(
        &'a self,
        list: &CueList,
        paused: bool,
        ws: &'a Workspace,
    ) -> impl Iterator<Item = (CueId, Vec<CueId>)> + 'a {
        let at = ws.cue_lists.iter().position(|l| l.id == list.id);
        // Each runtime is looked at where that is not much more than there are cues in the list.
        let all = self.slots.len() / 2 <= list.cues.len();
        let near = (!all).then(|| self.runs_near(list)).into_iter().flatten();
        let near = near.filter_map(|cue| Some((cue, self.slots.get(&cue)?)));
        let every = all.then(|| self.slots.iter().map(|(cue, slot)| (*cue, slot)));
        let some = every.into_iter().flatten().chain(near);
        some.filter_map(move |(cue, slot)| {
            let (of, groups) = slot_runs(slot, paused).then(|| self.place_of_run(ws, cue))??;
            (Some(of) == at).then_some((cue, groups))
        })
    }

    fn cue_runs(&self, cue: CueId, paused: bool) -> bool {
        self.slots.get(&cue).is_some_and(|s| slot_runs(s, paused))
    }

    /// The option on every top-level cue of the list with something `active` in it
    /// ([`Self::active_in`]), but for Start cue `by` ([`Self::spared`]). A devamp goes to each cue
    /// that loops.
    fn list_second_trigger(
        &mut self,
        list: &CueList,
        option: SecondTrigger,
        by: Option<CueId>,
        active: Vec<(CueId, Vec<CueId>)>,
        cx: &mut Ctx,
    ) {
        if option == SecondTrigger::Devamp {
            let order = DevampOrder {
                start_next: false,
                stop: false,
                mode: DevampMode::CurrentSlice,
            };
            for cue in tree::descendants(&list.cues) {
                let loops = matches!(
                    cue.kind,
                    CueKind::Audio { .. }
                        | CueKind::Video { .. }
                        | CueKind::Group {
                            mode: GroupMode::Playlist { loop_: true, .. },
                            ..
                        }
                );
                if loops && self.cue_runs(cue.id, true) {
                    self.devamp(None, cue.id, order, cx.now, cx);
                }
            }
            return;
        }
        let spared = by.and_then(|by| self.spared(by, cx.ws));
        // The groups around it have no run, so what runs in them is taken cue by cue.
        let around = (spared.and_then(|by| self.place_of(cx.ws, by))).map_or(Vec::new(), |p| p.1);
        let others = active.iter().filter(|(cue, _)| Some(*cue) != spared);
        let running: BTreeSet<CueId> = others
            .map(|(cue, groups)| {
                let outermost = groups.iter().rev().find(|g| !around.contains(g));
                *outermost.unwrap_or(cue)
            })
            .collect();
        for (cue, _) in active {
            self.touch(cue);
        }
        // The two stops differ only for effects: a hard stop leaves nothing of them ringing.
        let how = match option {
            SecondTrigger::HardStop | SecondTrigger::HardStopAndRestart => StopHow::Cut,
            _ => StopHow::Ring,
        };
        self.with_ducks_held(cx, |e, cx| {
            for cue in running {
                if option == SecondTrigger::Panic {
                    e.panic_tree(cue, cx);
                } else {
                    e.stop_tree(cue, how, cx);
                }
            }
        });
        // As a group's: what its cues that have ended still sound goes the same way.
        let end = match option {
            SecondTrigger::Panic => Some(self.panic_frames(cx.ws))
                .filter(|f| *f > 0)
                .map(|f| cx.now.saturating_add(f)),
            _ if how == StopHow::Cut => None,
            _ => return,
        };
        let rings: BTreeSet<CueId> = self.tails.values().map(|t| t.cue).collect();
        let rings = self.cues_of(list.id, rings, cx.ws);
        self.silence_tails(|_, t| rings.contains(&t.cue), end, cx);
    }

    /// "Fade and stop others" of a list: the cues of every other list and cart, but for the Start
    /// cue `by` that started this one.
    pub(super) fn stop_other_lists(&mut self, by: Option<CueId>, list: &CueList, cx: &mut Ctx) {
        let others = list.settings.fade_and_stop_others;
        let ws = cx.ws;
        let spared = by.and_then(|by| self.spared(by, ws));
        let mine = ws.cue_lists.iter().position(|l| l.id == list.id);
        let targets = self
            .slots
            .iter()
            .filter(|(id, slot)| {
                // Another list the same key or second has just started plays on.
                Some(**id) != spared
                    && !self.event_touched(**id)
                    && super::others::can_be_stopped(slot)
            })
            .filter_map(|(id, _)| {
                let (of, groups) = self.place_of_run(ws, *id)?;
                (Some(of) != mine).then_some((groups.len(), *id))
            })
            .collect();
        self.fade_out_and_stop(targets, others.duration, cx);
    }

    /// Loads each cue of a cart that is idle, armed and has no problem to `time`, row by row, at
    /// most `room`. How many it loaded, and how many had no room.
    pub(super) fn load_cart(
        &mut self,
        cart: &CueList,
        room: usize,
        time: f64,
        route: Route,
        cx: &mut Ctx,
    ) -> (usize, usize) {
        let mut cues: Vec<_> = self.loadable(cart).collect();
        cues.sort_by_key(|(tile, _)| *tile);
        let count = cues.len();
        for (_, cue) in cues.into_iter().take(room) {
            let time = self.load_time(cue, time, cx);
            self.load_tree(cue, time, false, route, cx);
        }
        (count.min(room), count.saturating_sub(room))
    }

    /// "Duck others" of a list: every other list's cues, while one of its own is active.
    pub(super) fn duck_other_lists(
        &mut self,
        list: CueListId,
        duck: DuckOthers,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        let frames = cx.secs(duck.duration, &self.config);
        self.start_list_duck(list, Duck::new(duck.db, frames), at, cx);
    }

    /// How many cues stand loaded.
    pub fn loaded_count(&self) -> usize {
        self.slots.loaded_count()
    }

    fn loadable<'a>(
        &'a self,
        cart: &'a CueList,
    ) -> impl Iterator<Item = (Option<crate::cart::CartPosition>, CueId)> + 'a {
        cart.cues
            .iter()
            .filter(|c| {
                !self.slots.contains_key(&c.id)
                    && self.is_armed(c)
                    && !self.has_problems(c.id)
                    && !self.plays_in_show(c.id)
            })
            .map(|c| (c.cart_position, c.id))
    }

    /// The cart started in the last call that had cues left unloaded for want of room, and how many.
    pub fn cart_cues_not_loaded(&self) -> Option<(CueListId, usize)> {
        self.cart_left.filter(|_| self.worked_out)
    }
}

/// Whether what has `slot` runs, as a second trigger of its list counts it.
fn slot_runs(slot: &Slot, paused: bool) -> bool {
    matches!(slot, Slot::Active(run)
        if !run.is_broken() && !run.panicked && (paused || run.paused_at.is_none()))
}
