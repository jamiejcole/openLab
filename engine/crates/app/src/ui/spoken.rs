// SPDX-License-Identifier: GPL-3.0-or-later

//! What the app says to a screen reader beyond the name and role each control gives itself: a
//! cue's row or tile in words, where the operator is in the list, and a few notices.
//!
//! The toolkit builds its accessibility tree only while a screen reader has asked for it; all of
//! this is behind the same question ([`listens`]), so without one nothing is worked out. None of
//! it moves the keyboard focus: the row the operator is on is named to the reader as the place
//! it is at ([`Speech`]), while the keys stay with the window as they were.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use eframe::egui::accesskit::{Action, Live, NodeId, Rect, Role};
use eframe::egui::{
    self, Context, Event, FullOutput, Id, LayerId, Plugin, Response, Ui, ViewportId,
};
use openlab_core::protocol::WireCueState;
use openlab_core::{ContinueMode, Cue, CueId, CueKind};

use super::cue_list::{held_back, resting_shown, state_detail};
use super::stand_back::Asks;
use crate::store::Store;
use crate::strings::spoken as words;
use crate::{cues, strings};

/// Whether a screen reader (or a test) has asked for the accessibility tree.
pub fn listens(ui: &Ui) -> bool {
    let id = ui.unique_id();
    ui.ctx().accesskit_node_builder(id, |_| ()).is_some()
}

/// What a row or tile is besides its cue.
#[derive(Clone, Copy, Debug, Default)]
pub struct Place {
    pub playhead: bool,
    /// How many groups a row is in.
    pub depth: u16,
    /// Whether a group shows its cues; none for any other cue and in a cart.
    pub open: Option<bool>,
    pub tile: bool,
}

/// A cue's row or tile in words: its number and name, its state and marks, then why it is broken,
/// its type, target and the times that are not zero. No running time: it would never be the same.
pub fn row(store: &Store, cue: &Cue, place: &Place) -> String {
    let title = cues::title(store, cue);
    // A cue whose levels a Fade moves goes on playing, as its mark says.
    let state = match store.state(cue.id).state {
        WireCueState::Fading => WireCueState::Running,
        state => state,
    };
    let mut said = strings::row(&title, state, place.playhead, held_back(store, cue));
    if store.is_ringing(cue.id) {
        said.push_str(", ");
        said.push_str(strings::effects::RINGING);
    }
    if store.is_crossfading_out(cue.id) {
        said.push_str(strings::ROW_CROSSFADING);
    }
    if store.auditioning.contains(&cue.id) {
        said.push_str(strings::ROW_AUDITIONING);
    }
    if cue.skipped(cue.armed) {
        said.push_str(words::SKIPPED);
    } else if !cue.armed {
        said.push_str(words::DISARMED);
    }
    if cue.flagged {
        said.push_str(words::FLAGGED);
    } else if place.open == Some(false) && super::cue_list::flagged_inside(cue) {
        said.push_str(words::FLAGGED_INSIDE);
    }

    let mut details = Vec::new();
    details.extend(why(store, cue.id));
    details.push(strings::kind(cue.kind.type_name()).to_owned());
    details.extend(target(store, cue));
    if cue.pre_wait > 0.0 {
        details.push(words::pre_wait(cue.pre_wait));
    }
    let length = resting_shown(store.workspace(), cue, store.durations.get(&cue.id))
        .or(store.shown_length(cue.id));
    if let Some(length) = length.filter(|l| *l > 0.0) {
        details.push(words::duration(length));
    }
    if !place.tile {
        // An auto-follow and a Wait cue's post-wait column reads the duration, said already.
        let timed = matches!(cue.kind, CueKind::Wait { .. });
        let wait = cues::post_wait(store, cue);
        let own = cue.continue_mode != ContinueMode::AutoFollow && !timed;
        if wait > 0.0 && (own || store.join(cue.id).is_some()) {
            details.push(words::post_wait(wait));
        }
        if cue.continue_mode != ContinueMode::DoNotContinue {
            details.push(strings::continue_mode(cue.continue_mode).to_owned());
        }
        if place.depth > 0 {
            details.push(words::level(place.depth.saturating_add(1)));
        }
    }
    words::details(&said, &details)
}

/// Why a cue is marked, its sentences run on in one line of words.
fn why(store: &Store, cue: CueId) -> Option<String> {
    let why = state_detail(store, cue)?;
    let lines: Vec<&str> = why.lines().map(|l| l.trim_end_matches('.')).collect();
    Some(lines.join(", "))
}

fn target(store: &Store, cue: &Cue) -> Option<String> {
    let kind = &cue.kind;
    if kind.has_media() {
        return Some(match kind.media() {
            Some(media) => {
                let path = media.as_str();
                words::file(path.rsplit(['/', '\\']).next().unwrap_or(path))
            }
            None => words::NO_FILE.to_owned(),
        });
    }
    if !kind.has_target() {
        return None;
    }
    let name = if kind.target_type().is_cue() {
        let target = kind.cue_target().and_then(|id| store.target(id));
        target.map(|t| match t.cue() {
            Some(cue) => cues::title(store, cue),
            None => cues::target_label(store, t).into_owned(),
        })
    } else {
        let patches = &store.workspace().patches;
        let patch = (kind.target_patch()).and_then(|id| patches.iter().find(|p| p.id == id));
        patch.map(|p| strings::settings::shown_patch(&p.name).to_owned())
    };
    Some(name.map_or_else(|| words::NO_TARGET.to_owned(), |n| words::target(&n)))
}

/// Gives a row or tile its name, whether it is selected, its place, and a group whether it is open.
pub fn item(
    response: &Response,
    selected: bool,
    at: usize,
    open: Option<bool>,
    said: impl Fn() -> String,
) {
    response.widget_info(|| egui::WidgetInfo::labeled(Role::ListItem, true, said()));
    let ctx = &response.ctx;
    ctx.accesskit_node_builder(response.id, |node| {
        node.set_selected(selected);
        node.set_position_in_set(at);
        if let Some(open) = open {
            node.set_expanded(open);
            node.add_action(if open {
                Action::Collapse
            } else {
                Action::Expand
            });
        }
    });
}

/// Names what holds the rows or tiles, `count` of them though only those in view are there.
pub fn items(ui: &Ui, count: usize, name: impl FnOnce() -> String) {
    let seen = ui.clip_rect();
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(Role::ListBox);
        node.set_label(name());
        node.set_size_of_set(count);
        node.set_multiselectable();
        node.set_bounds(Rect {
            x0: seen.min.x.into(),
            y0: seen.min.y.into(),
            x1: seen.max.x.into(),
            y1: seen.max.y.into(),
        });
    });
}

/// Keeps something only the pointer has a use for out of what is read.
pub fn unspoken(response: &Response) {
    let ctx = &response.ctx;
    ctx.accesskit_node_builder(response.id, |node| node.set_hidden());
}

/// This was pressed by a screen reader, or by Return with the toolkit's focus on it: a press with no
/// pointer, which is of the thing itself and never of the part of it the mouse rests over. What a
/// question covers is never pressed ([`Speech`]).
pub fn pressed(ui: &Ui, response: &Response) -> bool {
    response.clicked() && !ui.input(|i| i.pointer.any_released())
}

/// A screen reader asked for a group to be opened or closed.
pub fn folded(ui: &Ui, response: &Response) -> Option<bool> {
    ui.input(|i| {
        let asked = |action| i.has_accesskit_action_request(response.id, action);
        (asked(Action::Expand).then_some(true)).or(asked(Action::Collapse).then_some(false))
    })
}

/// A row or tile a screen reader put the toolkit's focus on lets the reader go when another cue is
/// chosen (`moved`), to follow it there.
pub fn hold(response: &Response, moved: bool) {
    if moved && response.has_focus() {
        response.surrender_focus();
    }
}

/// The list took an arrow: the toolkit does not also step its focus to the next button with it, and
/// a reader that was on a button is let go to follow the row.
pub fn list_moved(ctx: &Context) {
    ctx.memory_mut(|m| {
        if let Some(on) = m.focused() {
            m.surrender_focus(on);
        }
    });
}

/// Lies over what was drawn in `whole` before it, which is under a dialog or sheet: neither the mouse
/// nor a screen reader presses any of it. The only way to draw a blocker. `asks`: what lies over it.
pub fn blocker(ui: &Ui, asks: Asks, whole: egui::Rect) -> Response {
    let id = ui.make_persistent_id(("blocker", asks));
    let cover = ui.interact(whole, id, egui::Sense::click_and_drag());
    let window = ui.ctx().viewport_id();
    ui.ctx()
        .with_plugin(|s: &mut Speech| s.covers.entry(window).or_default().push(cover.id));
    cover
}

/// Takes a reader's requests for things under a question or sheet out of the input, as a mouse's
/// press never reaches them. The toolkit does not look, so it is done here once for every control
/// there is.
fn drop_covered(ctx: &Context, covers: &[Id]) {
    let asked: Vec<NodeId> = ctx.input(|i| {
        let events = i.events.iter().filter_map(|e| match e {
            Event::AccessKitActionRequest(r) => Some(r.target_node),
            _ => None,
        });
        events.collect()
    });
    if asked.is_empty() {
        return;
    }
    // As the window was last drawn: each thing asked for, its layer, and whether a cover came after.
    let found: Vec<(NodeId, LayerId, bool)> = ctx.viewport(|v| {
        let mut found = Vec::new();
        for (layer, widgets) in v.prev_pass.widgets.layers() {
            for (at, widget) in widgets.iter().enumerate() {
                let node = widget.id.accesskit_id();
                if asked.contains(&node) {
                    let mut later = widgets.iter().skip(at + 1);
                    let under =
                        later.any(|w| covers.contains(&w.id) && w.rect.intersects(widget.rect));
                    found.push((node, *layer, under));
                }
            }
        }
        found
    });
    let covered: Vec<NodeId> = found
        .into_iter()
        .filter(|(_, layer, under)| *under || !ctx.memory(|m| m.allows_interaction(*layer)))
        .map(|(node, ..)| node)
        .collect();
    ctx.input_mut(|i| {
        i.events.retain(|e| match e {
            Event::AccessKitActionRequest(r) => !covered.contains(&r.target_node),
            _ => true,
        });
    });
}

/// Whether another row or tile was chosen last than when the list was last drawn.
pub fn moved(ui: &Ui, lead: Option<Id>) -> bool {
    let id = ui.scope_id().with("spoken lead");
    if !listens(ui) {
        return false;
    }
    ui.data_mut(|d| {
        let was = d.get_temp::<Option<Id>>(id);
        d.insert_temp(id, lead);
        was.is_some_and(|was| was != lead)
    })
}

/// Where a screen reader is told the operator is: the row chosen last, or the list while that is
/// out of view. Only while nothing has the toolkit's focus, and only to the reader.
#[derive(Default)]
pub struct Speech {
    here: HashMap<ViewportId, Vec<Id>>,
    ending: Vec<Id>,
    covers: HashMap<ViewportId, Vec<Id>>,
}

impl Plugin for Speech {
    fn debug_name(&self) -> &'static str {
        "speech"
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        let window = ui.ctx().viewport_id();
        let covers = self.covers.remove(&window).unwrap_or_default();
        drop_covered(ui.ctx(), &covers);
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let window = ui.ctx().viewport_id();
        self.ending = self.here.remove(&window).unwrap_or_default();
    }

    fn output_hook(&mut self, _: &Context, output: &mut FullOutput) {
        let ending = std::mem::take(&mut self.ending);
        let Some(update) = &mut output.platform_output.accesskit_update else {
            return;
        };
        if update.tree.as_ref().map(|t| t.root) != Some(update.focus) {
            return;
        }
        // One that has no node in this pass must not be named: the system's side stops on it.
        let there = |id: &Id| update.nodes.iter().any(|(n, _)| *n == id.accesskit_id());
        if let Some(id) = ending.into_iter().find(there) {
            update.focus = id.accesskit_id();
        }
    }
}

/// The list drawn in `ui` has the keys: the operator is on `item`, or on the list itself.
pub fn here(ui: &Ui, item: Option<Id>) {
    if listens(ui) {
        let window = ui.ctx().viewport_id();
        let places = item.into_iter().chain([ui.unique_id()]).collect();
        ui.ctx()
            .with_plugin(|s: &mut Speech| s.here.insert(window, places));
    }
}

/// How long cues that break are gathered after one was told of, seconds.
const GATHER: f64 = 2.0;
/// How long a notice's words stay to be found by a reader that looks for them, seconds.
const STAYS: f64 = 10.0;

/// The notices a workspace window tells a screen reader, each once: a cue that breaks, Show Mode
/// on and off, and the engine's alarm.
#[derive(Debug, Default)]
pub struct Notices {
    /// What the window last looked at; none while no screen reader listens.
    seen: Option<Seen>,
    /// Two places used by turns, so that the same words are news again.
    said: [(String, bool); 2],
    turn: usize,
    said_at: f64,
    /// Cues that broke since the last notice of any, and when that was.
    breaking: Vec<CueId>,
    told_at: Option<f64>,
}

#[derive(Debug)]
struct Seen {
    show_mode: bool,
    broken: HashSet<CueId>,
    problems: u64,
}

impl Notices {
    /// `urgent`: said at once, over what the reader is saying.
    fn say(&mut self, text: String, urgent: bool, now: f64) {
        self.said_at = now;
        self.turn = 1 - self.turn;
        self.said = Default::default();
        if let Some(said) = self.said.get_mut(self.turn) {
            *said = (text, urgent);
        }
    }

    /// What there is to say now, `now` in the toolkit's time; the seconds until there may be more.
    fn look(&mut self, store: &Store, now: f64, urgent: Option<String>) -> Option<f64> {
        let show_mode = store.document.show_mode;
        let problems = store.problems_changed;
        let broken = || store.broken().map(|(id, _)| id).collect();
        let mut news: Vec<String> = Vec::new();
        match &mut self.seen {
            None => {
                self.seen = Some(Seen {
                    show_mode,
                    broken: broken(),
                    problems,
                });
            }
            Some(seen) => {
                if std::mem::replace(&mut seen.show_mode, show_mode) != show_mode {
                    news.push(
                        if show_mode {
                            words::SHOW_MODE_ON
                        } else {
                            words::SHOW_MODE_OFF
                        }
                        .to_owned(),
                    );
                }
                if std::mem::replace(&mut seen.problems, problems) != problems {
                    let was = std::mem::replace(&mut seen.broken, broken());
                    let new = seen.broken.iter().filter(|id| !was.contains(id));
                    self.breaking.extend(new);
                }
            }
        }
        // One mended meanwhile is no news.
        self.breaking.retain(|id| !store.problems(*id).is_empty());
        let mut wait = None;
        if !self.breaking.is_empty() {
            let left = self.told_at.map_or(0.0, |at| at + GATHER - now);
            if left > 0.0 {
                wait = Some(left);
            } else {
                self.told_at = Some(now);
                news.push(broke(store, &std::mem::take(&mut self.breaking)));
            }
        }
        let is_urgent = urgent.is_some();
        let all: Vec<String> = urgent.into_iter().chain(news).collect();
        if !all.is_empty() {
            self.say(all.join(". "), is_urgent, now);
        }
        wait
    }
}

fn broke(store: &Store, cues: &[CueId]) -> String {
    match cues {
        [one] => {
            let title = store.cue(*one).map(|c| cues::title(store, c));
            words::broken(&title.unwrap_or_default(), why(store, *one).as_deref())
        }
        many => words::many_broken(many.len()),
    }
}

/// The engine's alarm as a window's notices see it.
pub enum Alarm {
    None,
    Told,
    /// Up and not told yet.
    New(String),
}

/// Tells the window's notices.
pub fn notices(ui: &Ui, store: &Store, told: &mut Notices, bound: bool, alarm: Alarm) {
    if !listens(ui) {
        if told.seen.is_some() {
            *told = Notices::default();
        }
        return;
    }
    let now = ui.input(|i| i.time);
    let alarm = match alarm {
        Alarm::New(words) => Some(words),
        Alarm::Told => None,
        // Put away or over, it is not left to be found.
        Alarm::None => {
            for said in told.said.iter_mut().filter(|(_, urgent)| *urgent) {
                *said = Default::default();
            }
            None
        }
    };
    // With no engine the workspace is only what was last heard of it.
    let mut wait = None;
    if bound {
        wait = told.look(store, now, alarm);
    } else if let Some(alarm) = alarm {
        told.say(alarm, true, now);
    }
    if told.said.iter().any(|(text, _)| !text.is_empty()) {
        let left = told.said_at + STAYS - now;
        if left > 0.0 {
            wait = Some(wait.map_or(left, |w: f64| w.min(left)));
        } else {
            told.said = Default::default();
        }
    }
    if let Some(wait) = wait {
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(wait));
    }
    for (at, (text, urgent)) in told.said.iter().enumerate() {
        let id = ui.scope_id().with(("spoken notice", at));
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(Role::Status);
            node.set_live(if *urgent {
                Live::Assertive
            } else {
                Live::Polite
            });
            if text.is_empty() {
                node.set_hidden();
            } else {
                node.set_label(text.as_str());
            }
        });
    }
}
