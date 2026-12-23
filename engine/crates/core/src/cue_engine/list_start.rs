// SPDX-License-Identifier: GPL-3.0-or-later

//! Starting a cue list or cart itself, by its triggers or a `start` naming it (QLab 5 manual
//! pp. 134, 137): a list gets a GO, a cart has its cues loaded, each with the options the list
//! keeps beside its triggers. A GO aimed at the list by the operator is not a start of it: none
//! of those options stands between GO and the show.

use std::collections::HashSet;

use crate::cue::{Cue, CueKind, GroupMode, SecondTrigger};
use crate::model::{CueId, CueList, CueListId};
use crate::stops::list_release_stops;
use crate::tree;

use super::audition::Route;
use super::control::DevampOrder;
use super::operations::{StartPath, StopHow};
use super::others::Duck;
use super::run::Slot;
use super::types::{Action, EngineWarning, GoIgnoredReason};
use super::waiting::Covers;
use super::{Ctx, CueEngine};
use crate::cue::DevampMode;

/// Most cues that stand loaded, in all open shows together, after a start of a cart. A loaded cue holds an
/// open stream (or picture), of which the engine has a fixed number, and a GO that finds none
/// fails: a cart of 225 cues must not take them all.
pub const MAX_CART_LOADS: usize = 64;

impl CueEngine {
    pub(super) fn start_list(&mut self, list: CueListId, room: usize, cx: &mut Ctx) {
        self.cart_left = 0;
        let ws = cx.ws;
        let Some(model) = ws.cue_lists.iter().find(|l| l.id == list) else {
            return cx.warn(EngineWarning::UnknownList { list });
        };
        let settings = &model.settings;
        let ignored = |reason, cx: &mut Ctx| cx.out.push(Action::GoIgnored { list, reason });
        let option = settings.second_trigger.effective(&CueKind::Memo);
        if option != SecondTrigger::Nothing && self.list_active(model, false) {
            // The stop and the start of a restart are one: a repeat of the press just made must
            // not do the first without the second.
            if option == SecondTrigger::HardStopAndRestart && self.list_double_go(list, cx) {
                return ignored(GoIgnoredReason::DoubleGo, cx);
            }
            self.list_second_trigger(model, option, cx);
            if option != SecondTrigger::HardStopAndRestart {
                return;
            }
        }
        if !settings.armed {
            return;
        }
        // A load plays nothing, so it has no others to stop or duck.
        if model.is_cart() {
            return self.load_cart(model, room, cx);
        }
        if self.list_double_go(list, cx) {
            return ignored(GoIgnoredReason::DoubleGo, cx);
        }
        // Nothing else is touched for a start that starts nothing.
        let plays = self
            .standing_by(ws, list)
            .is_some_and(|c| !self.comes_late(c.id, ws) && self.go_plays(c.id, cx))
            && self.budget_left(cx);
        if plays {
            self.stop_other_lists(model, cx);
        }
        if let Err(reason) = self.go_on(list, cx.now, Route::Show, cx) {
            return ignored(reason, cx);
        }
        if let Some(playhead) = self.playheads.get_mut(&list) {
            playhead.last_go = Some(cx.now);
        }
        let duck = settings.duck_others;
        if duck.enabled && plays && self.list_active(model, true) {
            let frames = cx.secs(duck.duration, &self.config);
            self.list_ducks.insert(list, Duck::new(duck.db, frames));
            self.apply_ducks(cx.now, frames, cx);
        }
    }

    /// The key that started the list went up: its second-trigger option, if it is set for the
    /// release and a cue of the list is active (paused included), as a cue's.
    pub(super) fn list_trigger_released(&mut self, list: CueListId, cx: &mut Ctx) {
        let Some(model) = cx.ws.cue_lists.iter().find(|l| l.id == list) else {
            return;
        };
        let settings = &model.settings;
        let option = settings.second_trigger.effective(&CueKind::Memo);
        // Also when the press it ends still waits.
        if list_release_stops(settings) {
            self.halt(Covers::List(list));
        }
        if !settings.second_trigger_on_release
            || option == SecondTrigger::Nothing
            || !self.list_active(model, true)
        {
            return;
        }
        if option == SecondTrigger::HardStopAndRestart {
            // With no protection against a repeat: the press this ends is the GO just made.
            self.list_second_trigger(model, option, cx);
            if settings.armed
                && !model.is_cart()
                && let Err(reason) = self.go_on(list, cx.now, Route::Show, cx)
            {
                cx.out.push(Action::GoIgnored { list, reason });
            }
            return;
        }
        self.list_second_trigger(model, option, cx);
    }

    /// Whether a GO on `cue` starts or resumes an action: its own, or one of the cues its continues
    /// lead to. Not so for a skipped, disarmed or broken cue, a group with none inside that would
    /// play, or a cue under way whose second trigger only stops it or does nothing.
    fn go_plays(&self, cue: CueId, cx: &Ctx) -> bool {
        self.sequence(cue, cx).cues.iter().any(|(id, _)| {
            cx.ws.find_cue(*id).is_some_and(|c| {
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
        self.playheads
            .get(&list)
            .and_then(|p| p.last_go)
            .is_some_and(|last| cx.now >= last && cx.now - last < interval)
    }

    /// Whether a cue of the list is active as a cue's second trigger counts it: not broken, not
    /// fading out in a panic, and paused only if `paused` says so.
    pub(super) fn list_active(&self, list: &CueList, paused: bool) -> bool {
        tree::descendants(&list.cues).any(|c| self.cue_runs(c.id, paused))
    }

    fn cue_runs(&self, cue: CueId, paused: bool) -> bool {
        matches!(self.slots.get(&cue), Some(Slot::Active(run))
            if !run.is_broken() && !run.panicked && (paused || run.paused_at.is_none()))
            && !self.started_since(cue)
    }

    /// The option on every top-level cue of the list with something active in it. A devamp goes to
    /// each cue that loops.
    fn list_second_trigger(&mut self, list: &CueList, option: SecondTrigger, cx: &mut Ctx) {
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
        let running: Vec<CueId> = list
            .cues
            .iter()
            .filter(|c| {
                tree::descendants(std::slice::from_ref(*c)).any(|c| self.cue_runs(c.id, true))
            })
            .map(|c| c.id)
            .collect();
        for cue in tree::descendants(&list.cues) {
            if self.cue_runs(cue.id, true) {
                self.touch(cue.id);
            }
        }
        // The two stops differ only for effects: a hard stop leaves nothing of them ringing.
        let how = match option {
            SecondTrigger::HardStop | SecondTrigger::HardStopAndRestart => StopHow::Cut,
            _ => StopHow::Ring,
        };
        self.halt(Covers::List(list.id));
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
        for cue in &list.cues {
            self.silence_tree(cue.id, end, cx);
        }
    }

    /// "Fade and stop others" of a list: the cues of every other list and cart.
    fn stop_other_lists(&mut self, list: &CueList, cx: &mut Ctx) {
        let others = list.settings.fade_and_stop_others;
        if !others.enabled {
            return;
        }
        let ws = cx.ws;
        let mine: HashSet<CueId> = tree::descendants(&list.cues).map(|c| c.id).collect();
        let targets = self
            .slots
            .iter()
            .filter(|(id, slot)| {
                // Another list the same key or second has just started plays on.
                !mine.contains(*id)
                    && !self.event_touched(**id)
                    && super::others::can_be_stopped(slot)
            })
            .filter_map(|(id, _)| Some((self.place_of(ws, *id)?.1.len(), *id)))
            .collect();
        let halted = self.halt(Covers::OtherLists(list.id));
        self.fade_out_and_stop(targets, others.duration, halted, cx);
    }

    /// Loads each cue of a cart that is idle, armed and has no problem, row by row, at
    /// most `room`.
    fn load_cart(&mut self, cart: &CueList, room: usize, cx: &mut Ctx) {
        let mut left: Vec<_> = self.loadable(cart).collect();
        left.sort_by_key(|(tile, _)| *tile);
        self.cart_left = left.len().saturating_sub(room);
        for (_, cue) in left.into_iter().take(room) {
            self.load_tree(cue, 0.0, false, Route::Show, cx);
        }
    }

    /// How many cues stand loaded.
    pub fn loaded_count(&self) -> usize {
        self.slots
            .values()
            .filter(|s| matches!(s, Slot::Loaded(_)))
            .count()
    }

    fn loadable<'a>(
        &'a self,
        cart: &'a CueList,
    ) -> impl Iterator<Item = (Option<crate::cart::CartPosition>, CueId)> + 'a {
        cart.cues
            .iter()
            .filter(|c| {
                !self.slots.contains_key(&c.id) && self.is_armed(c) && !self.has_problems(c.id)
            })
            .map(|c| (c.cart_position, c.id))
    }

    /// How many cues the last start of a cart left unloaded for want of room.
    pub fn cart_cues_not_loaded(&self) -> usize {
        self.cart_left
    }
}
