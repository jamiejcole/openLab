// SPDX-License-Identifier: GPL-3.0-or-later

//! What a cue does to a cue list or cart it is aimed at (QLab 5 manual pp. 94, 134, 137): a Start
//! is a GO on the list, a Load loads what that GO would start, a GoTo makes the list the one GO
//! acts on, and a Stop, Pause or Reset acts on all that runs in it, but not on the acting cue
//! itself. A Fade of a list is one of a Group (`fade.rs`).
//!
//! Lists can start each other for ever, and a GO reads its list, so beside the cues a call starts
//! the lists it starts or loads this way are counted too: at most [`LIST_MARGIN`] and one for each list of
//! the show, at one sample, for cues that have had their turns there. A cycle that acts on the cues in them is cut as one on a group is (`repeats.rs`).

use std::collections::BTreeSet;

use crate::audition::AuditionOutputs;
use crate::cue::{Cue, CueKind};
use crate::model::{CueId, CueList, CueListId, Workspace};

use super::audition::Route;
use super::list_start::MAX_CART_LOADS;
use super::operations::StopHow;
use super::repeats::Act;
use super::run::Slot;
use super::time::SampleTime;
use super::types::{Action, EngineWarning, GoIgnoredReason};
use super::{Ctx, CueEngine, LIST_MARGIN};

/// What a cue that starts or loads a list did to it, for the show log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListAct {
    pub by: CueId,
    pub list: CueListId,
    pub came: ListActCame,
}

/// What came of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListActCame {
    /// A GO on the list: what stood by there started.
    Go { cue: CueId },
    /// The cue that stood by is skipped while it is disarmed: the playhead moved on from it, and
    /// nothing started.
    Skipped { cue: CueId },
    /// Nothing stands by in the list.
    NothingStandingBy,
    /// The list is disarmed, so it does not start.
    Disarmed,
    /// Its second trigger acted on its running cues, in place of the GO.
    SecondTrigger,
    /// The cart's cues loaded, all but `left`, which had no room.
    CartLoaded { left: usize },
}

/// How many cues a cart may still load, as the binary last counted it.
#[derive(Clone, Copy, Debug)]
pub(super) struct CartRoom {
    room: usize,
    /// How many cues stood loaded then, and how many carts have loaded since.
    loaded: usize,
    by_carts: usize,
}

impl Default for CartRoom {
    fn default() -> Self {
        Self {
            room: MAX_CART_LOADS,
            loaded: 0,
            by_carts: 0,
        }
    }
}

/// What an auditioned cue asks of the show's playheads. It waits until the auditions' part of the
/// call is done, and is dropped by whatever stops everything meanwhile.
#[derive(Clone, Copy, Debug)]
pub(super) enum Ask {
    /// GoTo cue `by` puts the playhead of `list` on `cue`; `None`: leaves it where it is.
    GoTo {
        by: CueId,
        list: CueListId,
        cue: Option<CueId>,
    },
    /// Start cue `by` GOes on `list` on sample `at`; what starts plays on `outputs`, and is paused
    /// at once if a Pause All came after the Start in the call.
    Go {
        by: CueId,
        list: CueListId,
        at: SampleTime,
        outputs: AuditionOutputs,
        paused: bool,
    },
    /// A Load cue loads what stands by in `list`, to `time`.
    Load {
        by: CueId,
        list: CueListId,
        time: f64,
        at: SampleTime,
        outputs: AuditionOutputs,
    },
}

impl CueEngine {
    /// Control cue `by`, aimed at `list`, acts on `at`.
    pub(super) fn control_list(&mut self, by: &Cue, list: &CueList, at: SampleTime, cx: &mut Ctx) {
        match &by.kind {
            CueKind::Start { .. } => self.start_list_by(by.id, list, at, cx),
            CueKind::Load { load_to_time, .. } => {
                self.load_list(by.id, list, *load_to_time, at, cx)
            }
            CueKind::GoTo { .. } => self.go_to_list(by.id, list, cx),
            CueKind::Arm { .. } => self.set_list_armed(list, true, cx),
            CueKind::Disarm { .. } => self.set_list_armed(list, false, cx),
            CueKind::Stop { .. } => {
                self.warn_list_in_show(by.id, list.id, cx);
                self.as_of(at, cx, |e, cx| e.stop_list(by.id, list, cx));
            }
            CueKind::Pause { .. } => {
                self.warn_list_in_show(by.id, list.id, cx);
                self.as_of(at, cx, |e, cx| {
                    for cue in e.running_in(Act::Pause, by.id, list, cx.ws) {
                        e.pause_one(cue, cx);
                    }
                    e.act_done(Act::Pause, list.id.as_target());
                });
            }
            CueKind::Reset { .. } => {
                self.warn_list_in_show(by.id, list.id, cx);
                self.as_of(at, cx, |e, cx| e.reset_list(by.id, list, cx));
            }
            // A problem of the cue, so only here when the problems are out of date (`control`).
            _ => cx.warn(EngineWarning::TargetWrongKind {
                cue: by.id,
                target: list.id.as_target(),
            }),
        }
    }

    /// Stops all that runs in the list; its loaded cues stay loaded and its playhead where it is.
    pub(super) fn stop_list(&mut self, by: CueId, list: &CueList, cx: &mut Ctx) {
        let running = self.running_in(Act::Stop, by, list, cx.ws);
        self.with_ducks_held(cx, |e, cx| {
            // Children before their groups.
            for cue in running.into_iter().rev() {
                e.stop_one(cue, StopHow::Ring, cx);
            }
        });
        self.act_done(Act::Stop, list.id.as_target());
    }

    /// Resets every cue of the list, as a Reset of each does; its playhead stays.
    fn reset_list(&mut self, by: CueId, list: &CueList, cx: &mut Ctx) {
        let held = match self.act_again(Act::Reset, list.id.as_target(), Some(by), cx.ws) {
            Some(changed) => changed,
            None => {
                let mut held = self.runs_near(list);
                held.extend(&self.continued);
                held.extend(self.ended_ahead.keys());
                if self.side.is_none() {
                    held.extend(&self.played);
                    held.extend(self.temp_targets.keys());
                }
                held
            }
        };
        for cue in self.of_list(by, list.id, held, cx.ws).into_iter().rev() {
            self.reset_one(cue, cx);
            self.forget_start(cue, cx);
        }
        self.act_done(Act::Reset, list.id.as_target());
        let rings: BTreeSet<CueId> = self.tails.values().map(|t| t.cue).collect();
        let rings = self.cues_of(list.id, rings, cx.ws);
        self.silence_tails(|_, t| rings.contains(&t.cue), None, cx);
    }

    /// The cues with a run in `list` for an `act` on it by cue `by` to look at, groups before their
    /// children, without `by` ([`Self::spared`]).
    fn running_in(&mut self, act: Act, by: CueId, list: &CueList, ws: &Workspace) -> Vec<CueId> {
        let mut look = match self.act_again(act, list.id.as_target(), Some(by), ws) {
            Some(changed) => changed,
            None => self.runs_near(list),
        };
        look.retain(|cue| {
            let slot = self.slots.get(cue);
            slot.is_some_and(|s| !matches!(s, Slot::Loaded(_) | Slot::Broken(_)))
        });
        self.of_list(by, list.id, look, ws)
    }

    /// Those of `cues` that are in `list`, groups before their children, without the acting cue.
    /// By the cue index: what it costs goes by `cues`, not by the show.
    fn of_list(
        &self,
        by: CueId,
        list: CueListId,
        cues: BTreeSet<CueId>,
        ws: &Workspace,
    ) -> Vec<CueId> {
        let spared = self.spared(by, ws);
        let mut found = self.cues_of(list, cues, ws);
        found.retain(|cue| Some(*cue) != spared);
        found
    }

    /// Those of `cues` that are in `list`, groups before their children.
    pub(super) fn cues_of(
        &self,
        list: CueListId,
        cues: BTreeSet<CueId>,
        ws: &Workspace,
    ) -> Vec<CueId> {
        let Some(at) = ws.cue_lists.iter().position(|l| l.id == list) else {
            return Vec::new();
        };
        let mut found: Vec<(usize, CueId)> = (cues.into_iter())
            .filter_map(|cue| {
                let (of, groups) = self.place_of(ws, cue)?;
                (of == at).then_some((groups.len(), cue))
            })
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, cue)| cue).collect()
    }

    /// The acting cue `by`, which leaves itself out of what it does to its own list, or its
    /// continue would be lost; not one inside a group that runs, which goes with that group.
    pub(super) fn spared(&self, by: CueId, ws: &Workspace) -> Option<CueId> {
        let groups = self.place_of(ws, by).map(|(_, groups)| groups);
        (!groups.unwrap_or_default().iter().any(|g| self.busy(*g))).then_some(by)
    }

    /// Counts a start or load of a list by cue `by`; `false` (and a warning): the sample has had all
    /// it may have and `by` has come round, so this one is dropped, and a cycle of lists with it.
    fn may_start_list(&mut self, by: CueId, list: &CueList, cx: &mut Ctx) -> bool {
        let done = match self.list_starts {
            (sample, n) if sample == cx.now => n,
            _ => 0,
        };
        let limit = cx.ws.cue_lists.len().saturating_add(LIST_MARGIN);
        if done >= limit && self.had_its_turns(by, list) {
            if self.repeats.tell(cx.now) {
                cx.warn_cut(by, limit);
            }
            return false;
        }
        self.list_starts = (cx.now, done.saturating_add(1));
        true
    }

    /// Start cue `by` aimed at `list`: a GO on a list, a load of a cart's cues.
    fn start_list_by(&mut self, by: CueId, list: &CueList, at: SampleTime, cx: &mut Ctx) {
        // One that stops what plays in the list, as its second trigger, is made however many came
        // before it: something else has to start that again.
        let stops = self.side.is_none() && self.list_start_silences(by, list, cx.ws);
        if !stops && !self.may_start_list(by, list, cx) {
            return;
        }
        if let Route::Audition(outputs) = self.route_of(by) {
            // The GO of the show's playhead, without the options a start of the list has: they act
            // on the show.
            if !self.is_list_armed(list) {
                self.note_act(by, list.id, ListActCame::Disarmed);
            } else if list.is_cart() {
                self.load_cart_by(by, list, 0.0, at, cx);
            } else if let Some(side) = &mut self.side {
                side.asks.push(Ask::Go {
                    by,
                    list: list.id,
                    at,
                    outputs,
                    paused: false,
                });
            }
            return;
        }
        if !list.is_cart() {
            return self.list_go(Some(by), list, at, cx);
        }
        if self.list_second_trigger_by(Some(by), list, at, cx) {
            return self.note_act(by, list.id, ListActCame::SecondTrigger);
        }
        if !self.is_list_armed(list) {
            return self.note_act(by, list.id, ListActCame::Disarmed);
        }
        self.load_cart_by(by, list, 0.0, at, cx);
    }

    /// Load cue `by` aimed at `list`: what a GO there would start is loaded to `time`, each cue of
    /// a cart to that time.
    fn load_list(&mut self, by: CueId, list: &CueList, time: f64, at: SampleTime, cx: &mut Ctx) {
        if !self.may_start_list(by, list, cx) {
            return;
        }
        if list.is_cart() {
            return self.load_cart_by(by, list, time, at, cx);
        }
        if let (Route::Audition(outputs), Some(side)) = (self.route_of(by), &mut self.side) {
            side.asks.push(Ask::Load {
                by,
                list: list.id,
                time,
                at,
                outputs,
            });
            return;
        }
        match self.standing_by(cx.ws, list.id).map(|c| c.id) {
            Some(cue) => {
                let time = self.load_time(cue, time, cx);
                self.as_of(at, cx, |e, cx| {
                    e.load_tree(cue, time, true, Route::Show, cx);
                });
            }
            None => self.note_act(by, list.id, ListActCame::NothingStandingBy),
        }
    }

    fn load_cart_by(&mut self, by: CueId, cart: &CueList, time: f64, at: SampleTime, cx: &mut Ctx) {
        let CartRoom {
            room,
            loaded,
            by_carts,
        } = self.cart_room;
        let used = self.loaded_count().saturating_sub(loaded).max(by_carts);
        let route = self.route_of(by);
        let room = room.saturating_sub(used);
        self.as_of(at, cx, |e, cx| {
            let (done, left) = e.load_cart(cart, room, time, route, cx);
            e.cart_room.by_carts = by_carts.saturating_add(done);
            e.note_act(by, cart.id, ListActCame::CartLoaded { left });
        });
    }

    /// The most cues a cart may load now (`MAX_CART_LOADS` for all open shows together, which only
    /// the binary can count), and the same for the auditions: what a cue that starts or loads a
    /// cart goes by, until told again. Tell it before each call.
    pub fn set_cart_room(&mut self, room: usize, auditions: usize) {
        self.audition_cart_room = auditions;
        self.take_cart_room(room);
    }

    pub(super) fn take_cart_room(&mut self, room: usize) {
        self.cart_room = CartRoom {
            room,
            loaded: self.loaded_count(),
            by_carts: 0,
        };
    }

    /// GoTo cue `by` aimed at `list`: GO acts on that list from now on (the binary keeps which list
    /// that is and goes by [`CueEngine::playhead_move`]), its playhead where it stands. A cart has
    /// none.
    fn go_to_list(&mut self, by: CueId, list: &CueList, cx: &mut Ctx) {
        if list.is_cart() {
            return;
        }
        let ask = Ask::GoTo {
            by,
            list: list.id,
            cue: None,
        };
        match &mut self.side {
            Some(side) => side.asks.push(ask),
            None => self.carry_out_go_to(by, list.id, None, cx),
        }
    }

    /// The playhead of `list` moves to `cue`, or is told anew where it stands.
    pub(super) fn carry_out_go_to(
        &mut self,
        by: CueId,
        list: CueListId,
        cue: Option<CueId>,
        cx: &mut Ctx,
    ) {
        self.note_go_to(by, list, cx.ws);
        match cue {
            Some(_) => self.move_playhead(list, cue, cx),
            None => {
                let cue = self.playhead(list);
                cx.out.push(Action::PlayheadChanged { list, cue });
            }
        }
    }

    /// Whether the list counts as armed: an Arm or Disarm cue's change wins for the rest of the
    /// call, as for a cue ([`Self::is_armed`]).
    pub(super) fn is_list_armed(&self, list: &CueList) -> bool {
        let own = list.settings.armed;
        self.armed_lists.get(&list.id).copied().unwrap_or(own)
    }

    fn set_list_armed(&mut self, list: &CueList, armed: bool, cx: &mut Ctx) {
        if self.is_list_armed(list) == armed {
            return;
        }
        self.armed_lists.insert(list.id, armed);
        cx.out.push(Action::SetListArmed {
            list: list.id,
            armed,
        });
    }

    /// What cues that start or load lists did to them in the last call, in order.
    pub fn list_acts(&self) -> &[ListAct] {
        &self.list_acts
    }

    pub(super) fn note_act(&mut self, by: CueId, list: CueListId, came: ListActCame) {
        // One for each start the call may make; a Load cue in a cycle adds no more.
        if self.list_acts.len() < MAX_ACTS {
            self.list_acts.push(ListAct { by, list, came });
        }
    }

    /// A GO on `list` for Start cue `by`, or for the list's own trigger or name (`None`), with the
    /// options the list keeps beside its triggers.
    pub(super) fn list_go(
        &mut self,
        by: Option<CueId>,
        list: &CueList,
        at: SampleTime,
        cx: &mut Ctx,
    ) {
        if self.list_second_trigger_by(by, list, at, cx) {
            if let Some(by) = by {
                self.note_act(by, list.id, ListActCame::SecondTrigger);
            }
            return;
        }
        if !self.is_list_armed(list) {
            if let Some(by) = by {
                self.note_act(by, list.id, ListActCame::Disarmed);
            }
            return;
        }
        // Protection against a double GO is for a hand on it, not for a cue of the show.
        if by.is_none() && self.list_double_go(list.id, cx) {
            let reason = GoIgnoredReason::DoubleGo;
            return cx.out.push(Action::GoIgnored {
                list: list.id,
                reason,
            });
        }
        let settings = &list.settings;
        let (stops, ducks) = (settings.fade_and_stop_others, settings.duck_others);
        // Nothing else is touched for a start that starts nothing.
        let plays = (stops.enabled || ducks.enabled)
            && (self.playhead(list.id)).is_some_and(|c| self.go_plays(c, cx))
            && self.budget_left(cx);
        if plays && stops.enabled {
            self.as_of(at, cx, |e, cx| e.stop_other_lists(by, list, cx));
        }
        let stood = self.stood_by(list.id, cx.ws);
        match (self.go_on(list.id, at, Route::Show, cx), by) {
            (Err(reason), None) => {
                return cx.out.push(Action::GoIgnored {
                    list: list.id,
                    reason,
                });
            }
            (Err(GoIgnoredReason::ChainLimit), Some(cue)) => {
                return cx.warn_cut(cue, cx.limit);
            }
            (Err(_), Some(by)) => {
                return self.note_act(by, list.id, ListActCame::NothingStandingBy);
            }
            (Ok(()), None) => {
                if let Some(playhead) = self.playheads.get_mut(&list.id) {
                    playhead.last_go = Some(cx.now);
                }
            }
            (Ok(()), Some(by)) => {
                if let Some(came) = stood {
                    self.note_act(by, list.id, came);
                }
            }
        }
        if plays && ducks.enabled && self.list_active(list, true, by, cx.ws) {
            self.duck_other_lists(list.id, ducks, at, cx);
        }
    }

    /// What a GO on `list` comes to if it is made, by the cue at the playhead.
    fn stood_by(&self, list: CueListId, ws: &Workspace) -> Option<ListActCame> {
        let cue = self.playhead(list)?;
        let skipped = self.cue_in(ws, cue).is_some_and(|c| self.is_skipped(c));
        Some(if skipped {
            ListActCame::Skipped { cue }
        } else {
            ListActCame::Go { cue }
        })
    }

    /// Says that auditioned cue `by` leaves a cue of `list` playing in the show.
    pub(super) fn warn_list_in_show(&mut self, by: CueId, list: CueListId, cx: &mut Ctx) {
        let Some(side) = &self.side else { return };
        if side.in_show().is_empty() {
            return;
        }
        let playing = self.first_in_show(list.as_target(), |e| {
            let playing = e.side.as_ref().map(|s| s.in_show().clone());
            let playing = e.of_list(by, list, playing.unwrap_or_default(), cx.ws);
            playing.first().copied()
        });
        if let Some(cue) = playing {
            let by = Some(by);
            cx.warn(EngineWarning::AuditionInShow { cue, by });
        }
    }

    /// Carries out what auditioned cue asked, on the show's playheads. Returns the cue its GO or
    /// load starts or loads among the auditions.
    pub(super) fn carry_out(&mut self, ask: Ask, cx: &mut Ctx) -> Option<Begin> {
        match ask {
            Ask::GoTo { by, list, cue } => {
                self.carry_out_go_to(by, list, cue, cx);
                None
            }
            Ask::Go {
                by,
                list,
                at,
                outputs,
                paused,
            } => {
                let stood = self.stood_by(list, cx.ws);
                let went = self.go_on(list, at, Route::Audition(outputs), cx);
                let Some(cue) = self.begun.take().filter(|_| went.is_ok()) else {
                    match went {
                        Err(GoIgnoredReason::ChainLimit) => cx.warn_cut(by, self.limit),
                        // The playhead stood on a skipped cue and has moved on, as on any GO.
                        Ok(()) => {
                            if let Some(came) = stood {
                                self.note_act(by, list, came);
                            }
                        }
                        Err(_) => self.note_act(by, list, ListActCame::NothingStandingBy),
                    }
                    return None;
                };
                self.note_act(by, list, ListActCame::Go { cue });
                Some(Begin {
                    cue,
                    at,
                    outputs,
                    load: None,
                    paused,
                })
            }
            Ask::Load {
                by,
                list,
                time,
                at,
                outputs,
            } => {
                let Some(cue) = self.playhead(list) else {
                    self.note_act(by, list, ListActCame::NothingStandingBy);
                    return None;
                };
                Some(Begin {
                    cue,
                    at,
                    outputs,
                    load: Some(time),
                    paused: false,
                })
            }
        }
    }

    /// In the auditions' engine: starts or loads what an ask came to.
    pub(super) fn begin(&mut self, begin: Begin, cx: &mut Ctx) {
        let Begin {
            cue,
            at,
            outputs,
            load,
            paused,
        } = begin;
        let route = Route::Audition(outputs);
        match load {
            None => {
                self.start(cue, at, route, cx);
                if paused {
                    // As a cue the Start itself had started: what is due now is under way.
                    self.drain(cx);
                    self.advance(cx);
                    self.pause_all(cx);
                }
            }
            Some(time) => {
                let time = self.load_time(cue, time, cx);
                self.as_of(at, cx, |e, cx| e.load_tree(cue, time, true, route, cx));
            }
        }
    }
}

/// Most of a call's [`ListAct`]s kept for the log.
const MAX_ACTS: usize = 256;

/// A cue an auditioned Start or Load cue aimed at a list starts, or loads to a time.
#[derive(Clone, Copy, Debug)]
pub(super) struct Begin {
    cue: CueId,
    at: SampleTime,
    outputs: AuditionOutputs,
    load: Option<f64>,
    paused: bool,
}
