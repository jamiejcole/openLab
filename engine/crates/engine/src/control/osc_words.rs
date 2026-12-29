// SPDX-License-Identifier: GPL-3.0-or-later

//! Edits, saves and switches of the show over OSC ([`ShowWord`]), each in the message's turn. One becomes
//! the message an app sends for it, so it is checked, undone and saved as that is.

use std::time::{Duration, Instant};

use openlab_core::protocol::{
    ClientMessage, DocId, ErrorCode, Request, RequestId, RuntimeChange, TransportAction,
};
use openlab_core::{
    CartPosition, Command, Cue, CueId, CueKind, CueListId, NetworkPatchId, Position, Target,
    Workspace, first_network_patch, new_cart_name, new_cue, new_list_name, target_refused,
};
use serde_json::{Value, json};

use super::client::Addr;
use super::docs::random_id;
use super::here::runs;
use super::{Control, DocCx, OscAnswer, ReplyTx, fail, notice, reply_channel};
use crate::diag::health::Throttle;
use crate::osc::{Beside, Doomed, Here, NewItem, Tell, Wanted, Warned, upper};

/// What the sender of a change to the cues is told in Show Mode.
const IN_SHOW_MODE: &str = "the workspace is in Show Mode, so its cues stay as they are";
/// What the sender of an edit or save is told while the show has no time for it.
const NO_TIME: &str = "edits and saves come faster than this show can take them: send it again";
const NOT_SAVED: &str = "the workspace has no file yet: save it in the app first";
const NO_CUE: &str = "there is no such cue";
const NONE_SELECTED: &str = "no cue is at the playhead";
const NONE_ACTIVE: &str = "no cue is running or paused";
const NOT_A_PLACE: &str = "a cue can only go into a group, a list or a cart";
const NOT_A_TILE: &str = "the tile is taken, or not one of a cart";
const NO_PATCH: &str = "the workspace has no output patch for it";

/// The work edits and saves over OSC may do at once: a GO behind them waits that long.
const WORK_AT_ONCE: Duration = Duration::from_millis(100);
/// How many times as long as they took they rest then, as the work of guests does.
const REST: u32 = 4;

/// The time these took of late: a flood of them must not keep the loop from a GO.
#[derive(Debug, Default)]
pub(super) struct Work {
    took: Duration,
    at: Option<Instant>,
}

impl Work {
    /// Whether there is time for one more at `now`.
    pub(super) fn has_time(&mut self, now: Instant) -> bool {
        let rested = (self.at.replace(now)).map_or(Duration::ZERO, |at| now.duration_since(at));
        self.took = self.took.saturating_sub(rested / REST);
        self.took < WORK_AT_ONCE
    }

    pub(super) fn took(&mut self, began: Instant, now: Instant) {
        self.took = self.took.saturating_add(now.duration_since(began));
        self.at = Some(now);
    }
}

/// Who was told of in a doc's warnings.
#[derive(Debug, Default)]
pub(super) struct Told {
    held: Warned<String>,
    /// What [`Warned`] counts from.
    since: Option<Instant>,
    left: Throttle,
}

impl Control {
    pub(super) fn osc_word(
        &mut self,
        doc: DocId,
        id: RequestId,
        here: &Here,
        source: &str,
        answer: &OscAnswer,
        to: &ReplyTx,
    ) {
        let now = self.eng.config.stall_clock.now();
        let Some(word) = here.word() else { return };
        let Some(mut cx) = self.cx_of(doc) else {
            return fail(to, id, ErrorCode::NoWorkspace, "it is not open");
        };
        let asked = match word.wanted(&here.args) {
            Ok(asked) => asked,
            Err(why) => return fail(to, id, ErrorCode::BadRequest, why),
        };
        let name = super::here::shown_name(&cx);
        let detail = format!("{}, workspace {name:?} (doc {doc})", word.path());
        cx.eng.observe_trigger(source.to_owned(), detail);
        if word.restructures() && cx.doc.show_mode {
            cx.tell_held(source, now);
            return fail(to, id, ErrorCode::CommandRefused, IN_SHOW_MODE);
        }
        if !word.switches_mode() && !cx.eng.osc_work.has_time(now) {
            return fail(to, id, ErrorCode::CommandRefused, NO_TIME);
        }
        let told = asked.clone();
        let Made { message, says } = match cx.made_of(id, asked) {
            Ok(made) => made,
            Err(why) => return fail(to, id, ErrorCode::CommandRefused, why),
        };
        let was_on = cx.doc.show_mode;
        // Its sender is told of it only once it is done, and of nothing if it is refused.
        if let Some(says) = &says {
            let _ = answer.set(says.clone());
        }
        self.eng.by_console = true;
        self.client(Addr::Doc(Some(doc)), message, to);
        if let (Wanted::New { .. }, Some(Value::String(new))) = (told, says) {
            self.stand_by_new(doc, id, &new);
        }
        self.eng.by_console = false;
        if let Some(mut cx) = self.cx_of(doc)
            && was_on
            && !cx.doc.show_mode
        {
            cx.tell_left_show_mode(source);
        }
        let ended = self.eng.config.stall_clock.now();
        if !word.switches_mode() {
            self.eng.osc_work.took(now, ended);
        }
    }

    /// The new cue becomes the selected one, as in QLab 5: the playhead goes to it, where one can stand.
    fn stand_by_new(&mut self, doc: DocId, id: RequestId, new: &str) {
        let Some(cx) = self.cx_of(doc) else { return };
        let ws = cx.doc.model.ws();
        let Some(cue) = uuid::Uuid::parse_str(new).ok().map(CueId) else {
            return;
        };
        let Some(list) = crate::osc::writes::top_level_list(ws, cue) else {
            return;
        };
        if ws.cue_lists.iter().any(|l| l.id == list && l.is_cart()) {
            return;
        }
        let action = TransportAction::SetPlayhead {
            list,
            cue: Some(cue),
        };
        // The answer is the edit's.
        let (nobody, _) = reply_channel();
        self.client(
            Addr::Doc(Some(doc)),
            ClientMessage::Transport { id, action },
            &nobody,
        );
    }
}

/// The message an app sends for what was asked, and what the sender is told once it is done.
struct Made {
    message: ClientMessage,
    says: Option<Value>,
}

impl DocCx<'_> {
    fn made_of(&self, id: RequestId, asked: Wanted) -> Result<Made, &'static str> {
        let ws = self.doc.model.ws();
        let request = |request| ClientMessage::Request { id, request };
        let (command, says) = match asked {
            Wanted::Undo => return Ok(Made::quiet(ClientMessage::Undo { id })),
            Wanted::Redo => return Ok(Made::quiet(ClientMessage::Redo { id })),
            Wanted::ShowMode(on) => {
                let on = on.unwrap_or(!self.doc.show_mode);
                return Ok(Made::quiet(request(Request::SetShowMode { on })));
            }
            Wanted::Save if self.doc.show_path.is_none() => return Err(NOT_SAVED),
            Wanted::Save => {
                return Ok(Made {
                    message: request(Request::Save),
                    says: Some(Value::Null),
                });
            }
            Wanted::New {
                item: NewItem::Cue(kind),
                beside,
            } => {
                let (command, new) = self.new_cue_command(kind, beside)?;
                (command, Some(json!(upper(new))))
            }
            Wanted::New { item, beside } => {
                let (command, new) = new_list_command(ws, item, beside)?;
                (command, Some(json!(upper(new))))
            }
            Wanted::Move { cue, index, parent } => {
                let from = ws.position(cue).ok_or(NO_CUE)?;
                let into = |list, parent| Position {
                    list,
                    parent,
                    index,
                };
                let to = match parent.map(|id| ws.target(id)) {
                    None => into(from.list, from.parent),
                    Some(Some(Target::List(list))) => into(list.id, None),
                    Some(Some(Target::Cue(group))) if is_group(group) => {
                        into(ws.position(group.id).ok_or(NO_CUE)?.list, Some(group.id))
                    }
                    Some(_) => return Err(NOT_A_PLACE),
                };
                let holds = to.parent.map_or(to.list.0, |group| group.0);
                let says = json!([{ "parent_cue_id": upper(holds), "index": index }]);
                let command = if parent.is_none() {
                    Command::MoveCue { id: cue, index }
                } else {
                    Command::ReparentCue { id: cue, to }
                };
                (command, Some(says))
            }
            Wanted::Delete(what) => (self.delete_command(&what)?, None),
            Wanted::Renumber {
                start,
                increment,
                prefix,
                suffix,
            } => {
                let command = Command::Renumber {
                    ids: vec![self.selected().ok_or(NONE_SELECTED)?],
                    start,
                    increment,
                    prefix,
                    suffix,
                };
                (command, None)
            }
        };
        Ok(Made {
            message: ClientMessage::Command {
                id,
                command: Box::new(command),
                coalesce: None,
            },
            says,
        })
    }

    /// The cue at the active list's playhead.
    fn selected(&self) -> Option<CueId> {
        self.doc.model.engine().playhead(self.active_list()?)
    }

    fn delete_command(&self, what: &Doomed) -> Result<Command, &'static str> {
        let ws = self.doc.model.ws();
        let id = match what {
            Doomed::Number(number) => (ws.cues())
                .find(|c| c.number.as_deref() == Some(number))
                .map(|c| c.id)
                .ok_or(NO_CUE)?,
            // A whole list goes only by its id: its number may be one a cue had a moment ago.
            Doomed::Id(id) => match ws.target(*id).ok_or(NO_CUE)? {
                Target::Cue(cue) => cue.id,
                Target::List(list) => return Ok(Command::RemoveCueList { id: list.id }),
            },
            Doomed::Selected => self.selected().ok_or(NONE_SELECTED)?,
            Doomed::Active => {
                let engine = self.doc.model.engine();
                let mut commands = Vec::new();
                let mut left: Vec<&Cue> = ws.cue_lists.iter().flat_map(|l| &l.cues).collect();
                while let Some(cue) = left.pop() {
                    if runs(engine.shown_state(cue.id), true) {
                        // With all that is in it.
                        commands.push(Command::RemoveCue { id: cue.id });
                    } else {
                        left.extend(cue.children());
                    }
                }
                if commands.is_empty() {
                    return Err(NONE_ACTIVE);
                }
                return Ok(Command::Transaction { commands });
            }
        };
        Ok(Command::RemoveCue { id })
    }

    /// A new cue as the apps make one: after the one it is put beside, or as they do after the selected one.
    fn new_cue_command(
        &self,
        kind: &str,
        beside: Option<Beside>,
    ) -> Result<(Command, CueId), &'static str> {
        let ws = self.doc.model.ws();
        let after = |cue: &Cue| {
            let at = ws.position(cue.id).ok_or(NO_CUE)?;
            let index = at.index + 1;
            Ok::<_, &'static str>(Position { index, ..at })
        };
        let end_of = |id: CueListId| {
            let list = ws.cue_lists.iter().find(|l| l.id == id).ok_or(NO_CUE)?;
            Ok::<_, &'static str>(Position {
                list: id,
                parent: None,
                index: list.cues.len(),
            })
        };
        let mut tile = None;
        let (at, near) = match beside {
            Some(Beside { id, tile: asked }) => match ws.target(id).ok_or(NO_CUE)? {
                Target::Cue(_) if asked.is_some() => return Err(NOT_A_TILE),
                Target::Cue(cue) => (after(cue)?, Some(cue)),
                Target::List(list) => {
                    if let Some(asked) = asked {
                        let free = !list.cues.iter().any(|c| c.cart_position == Some(asked));
                        if !free || !list.cart.is_some_and(|grid| grid.holds(asked)) {
                            return Err(NOT_A_TILE);
                        }
                        tile = Some(asked);
                    }
                    (end_of(list.id)?, None)
                }
            },
            None => match self.selected().and_then(|id| ws.find_cue(id)) {
                Some(group) if is_group(group) => {
                    let at = ws.position(group.id).ok_or(NO_CUE)?;
                    let into = Position {
                        list: at.list,
                        parent: Some(group.id),
                        index: group.children().len(),
                    };
                    (into, Some(group))
                }
                Some(cue) => (after(cue)?, Some(cue)),
                None => (end_of(self.active_list().ok_or(NO_CUE)?)?, None),
            },
        };
        add_command(ws, kind, at, near, tile)
    }

    /// Tells of `source`, whose change to the cues was held back.
    fn tell_held(&mut self, source: &str, now: Instant) {
        let told = &mut self.doc.osc_told;
        let since = *told.since.get_or_insert(now);
        let who = sender(source);
        let who = match told.held.due(who.to_owned(), now.duration_since(since)) {
            Some(Tell::ByName) => who,
            Some(Tell::AsOneOfMore) => "more senders",
            None => return,
        };
        let text =
            format!("OSC from {who} asked for a change to the cues in Show Mode: it was not made");
        self.warn("osc_edit_in_show_mode", text);
    }

    fn tell_left_show_mode(&mut self, source: &str) {
        let now = self.eng.config.clock.now_ms();
        if self.doc.osc_told.left.hit(now, 1).is_some() {
            let who = sender(source);
            self.warn(
                "osc_left_show_mode",
                format!("OSC from {who} put the workspace into Edit Mode"),
            );
        }
    }

    fn warn(&mut self, code: &str, text: String) {
        let changes = vec![RuntimeChange::Warning {
            warning: notice(code, text, None),
        }];
        self.observe_changes(&changes);
        self.runtime(changes);
    }
}

impl Made {
    fn quiet(message: ClientMessage) -> Self {
        Self {
            message,
            says: None,
        }
    }
}

/// The address in a source of the show log.
fn sender(source: &str) -> &str {
    source.strip_prefix("osc ").unwrap_or(source)
}

fn is_group(cue: &Cue) -> bool {
    matches!(cue.kind, CueKind::Group { .. })
}

/// `near`: what it starts out aimed at, if it can act on that.
fn add_command(
    ws: &Workspace,
    kind: &str,
    at: Position,
    near: Option<&Cue>,
    tile: Option<CartPosition>,
) -> Result<(Command, CueId), &'static str> {
    let mut commands = Vec::new();
    let mut network = ws.network_patches.first().map(|p| p.id);
    if kind == "network" && network.is_none() {
        let patch = first_network_patch(NetworkPatchId(random_id()));
        network = Some(patch.id);
        commands.push(Command::AddNetworkPatch { index: 0, patch });
    }
    let mut cue = new_cue(CueId(random_id()), kind, ws, network).ok_or(NO_PATCH)?;
    cue.cart_position = tile;
    if let Some(near) = near
        && cue.kind.has_target()
        && !target_refused(&cue, Target::Cue(near))
    {
        cue.kind.set_target(Some(near.id));
    }
    let id = cue.id;
    commands.push(Command::AddCue {
        at,
        cue,
        auto_number: true,
    });
    Ok((Command::Transaction { commands }, id))
}

/// A new list or cart, after the list it is put beside or the last.
fn new_list_command(
    ws: &Workspace,
    item: NewItem,
    beside: Option<Beside>,
) -> Result<(Command, CueListId), &'static str> {
    let lists = &ws.cue_lists;
    let index = match beside {
        None => lists.len(),
        Some(Beside { tile: Some(_), .. }) => return Err(NOT_A_TILE),
        Some(Beside { id, .. }) => {
            let at = lists.iter().position(|l| l.id.0 == id.0);
            at.ok_or("a list or cart goes after another list")? + 1
        }
    };
    let id = CueListId(random_id());
    let command = if item == NewItem::Cart {
        Command::AddCart {
            index,
            id,
            name: new_cart_name(lists.iter().filter(|l| l.is_cart()).count() + 1),
            grid: Default::default(),
        }
    } else {
        Command::AddCueList {
            index,
            id,
            name: new_list_name(lists.len() + 1),
        }
    };
    Ok((command, id))
}
