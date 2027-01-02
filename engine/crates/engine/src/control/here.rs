// SPDX-License-Identifier: GPL-3.0-or-later

//! What a message over OSC does to where the operator is: a GO, a playhead move, an action on the
//! selected cue or a write to it ([`Here`]). Worked out here, in the message's turn, by the dispatcher
//! the OSC side uses for all else, so it finds the playhead as the message before it left it.

use std::borrow::Cow;
use std::ops::ControlFlow;

use openlab_core::protocol::{ClientMessage, ErrorCode, RequestId, TransportAction, WireCueState};
use openlab_core::{
    CueId, CueList, CueListId, CueProperty, CueState, Input, OscAccess, WorkspaceId,
};
use serde_json::{Value, json};

use super::hush::stops_of_cues;
use super::inbox::reply;
use super::{DocCx, OscAnswer, ReplyTx, fail, ok};
use crate::osc::{
    CueField, Here, MATCH_BUDGET, OscInput, OscShow, Parsed, STATUS_ERROR, Setting, Target,
    resolve, writes,
};

/// What the sender of a read of a live value is told while the show has no time for it.
const NO_TIME: &str = "live values are asked for faster than this show can tell them: ask again";

/// The show as it is, as far as a [`Here`] asks.
struct Standing<'a, 'b>(&'a DocCx<'b>);

impl Standing<'_, '_> {
    fn list(&self, list: CueListId) -> Option<&CueList> {
        (self.0.doc.model.ws().cue_lists.iter()).find(|l| l.id == list)
    }
}

pub(super) fn runs(state: CueState, include_paused: bool) -> bool {
    writes::is_running(Some(state.into())) || include_paused && state == CueState::Paused
}

/// The name the show log and OSC call the workspace by.
pub(super) fn shown_name(cx: &DocCx<'_>) -> String {
    let path = cx.doc.show_path.as_ref().map(|p| p.to_string_lossy());
    let name = &cx.doc.model.ws().name;
    openlab_core::workspace_shown_name(name, path.as_deref())
}

impl OscShow for Standing<'_, '_> {
    fn workspace_id(&self) -> WorkspaceId {
        self.0.doc.model.ws().id
    }

    fn workspace_name(&self) -> Cow<'_, str> {
        shown_name(self.0).into()
    }

    fn access(&self) -> &OscAccess {
        &self.0.doc.model.ws().settings.osc_access
    }

    fn enabled(&self) -> bool {
        self.0.doc.model.ws().settings.osc_enabled
    }

    fn active_list(&self) -> Option<CueListId> {
        self.0.active_list()
    }

    fn playhead(&self, list: CueListId) -> Option<CueId> {
        self.0.doc.model.engine().playhead(list)
    }

    fn cue_by_number(&self, number: &str) -> Option<CueId> {
        let mut cues = self.0.doc.model.ws().cues();
        cues.find(|c| c.number.as_deref() == Some(number))
            .map(|c| c.id)
    }

    fn running_cues(&self, include_paused: bool) -> Vec<CueId> {
        let states = self.0.doc.model.engine().shown_states();
        let runs = states.filter(|(_, state)| runs(*state, include_paused));
        runs.map(|(cue, _)| cue).collect()
    }

    fn first_active(&self, list: CueListId) -> Option<CueId> {
        let engine = self.0.doc.model.engine();
        let list = self.list(list)?;
        openlab_core::descendants(&list.cues)
            .map(|cue| cue.id)
            .find(|cue| runs(engine.shown_state(*cue), true))
    }

    fn list_name(&self, list: CueListId) -> Option<String> {
        self.list(list).map(|l| l.name.clone())
    }

    fn list_by_number(&self, number: &str) -> Option<CueListId> {
        let mut lists = self.0.doc.model.ws().cue_lists.iter();
        lists
            .find(|l| l.number.as_deref() == Some(number))
            .map(|l| l.id)
    }

    fn cart_grid(&self, list: CueListId) -> Option<openlab_core::CartGrid> {
        self.list(list)?.cart
    }

    /// The two that `toggle` flips.
    fn list_property(&self, list: CueListId, field: CueField) -> Option<Value> {
        let settings = &self.list(list)?.settings;
        Some(json!(match field {
            CueField::Armed => settings.armed,
            CueField::Flagged => settings.flagged,
            _ => return None,
        }))
    }

    fn visit_targets(&self, visit: &mut dyn FnMut(Target, &str) -> ControlFlow<()>) {
        for cue in self.0.doc.model.ws().cues() {
            let number = cue.number.as_deref().unwrap_or("");
            if visit(Target::Cue(cue.id), number).is_break() {
                return;
            }
        }
    }

    fn cue_exists(&self, id: CueId) -> bool {
        self.0.doc.model.ws().find_cue(id).is_some()
    }

    /// Of what is read, only the switches, which `toggle` flips, and the states: what Pause or Resume
    /// Selected goes by.
    fn cue_property(&self, id: CueId, field: CueField) -> Option<Value> {
        if field.is_switch() {
            let ws = self.0.doc.model.ws();
            return writes::switch(ws, ws.find_cue(id)?, field).map(|on| json!(on));
        }
        let state = WireCueState::from(self.0.doc.model.engine().shown_state(id));
        Some(json!(match field {
            CueField::IsRunning => writes::is_running(Some(state)),
            CueField::IsPaused => state == WireCueState::Paused,
            CueField::IsBroken => state == WireCueState::Broken,
            _ => return None,
        }))
    }

    fn playlist_child(&self, group: CueId, field: CueField, text: &str) -> Option<CueId> {
        writes::playlist_child(self.0.doc.model.ws(), group, field, text)
    }

    fn new_target(&self, id: CueId, field: CueField, text: &str) -> Option<Option<CueId>> {
        writes::new_target(self.0.doc.model.ws(), id, field, text)
    }

    fn worked_out(&self, id: CueId, field: CueField, to: Setting) -> Option<CueProperty> {
        writes::worked_out(self.0.doc.model.ws(), id, field, to)
    }

    fn stepped(&self, id: CueId, field: CueField, by: f64) -> Option<f64> {
        let file = self.0.doc.checks.file_length(id);
        writes::stepped(self.0.doc.model.ws(), id, field, by, file)
    }

    fn live_value(&self, id: CueId, field: CueField) -> Option<Value> {
        let doc = &self.0.doc;
        let ws = doc.model.ws();
        let live = doc.model.engine().live_values(id, self.0.now());
        let file = doc.checks.file_channels(id);
        writes::live_value(ws, ws.find_cue(id)?, field, &live, file)
    }

    fn live_stepped(&self, id: CueId, field: CueField, by: f64) -> Option<f64> {
        let now = self.live_value(id, field)?;
        writes::live_stepped(self.0.doc.model.ws(), field, &now, by)
    }

    fn has_folder(&self) -> bool {
        self.0.doc.show_path.is_some()
    }

    fn writable(&self, id: CueId, field: CueField) -> bool {
        writes::writable(self.0.doc.model.ws(), id, field)
    }

    fn writes_take_effect(&self, id: CueId, field: CueField) -> bool {
        writes::writes_take_effect(self.0.doc.model.ws(), id, field)
    }

    fn top_level_list(&self, cue: CueId) -> Option<CueListId> {
        writes::top_level_list(self.0.doc.model.ws(), cue)
    }
}

impl DocCx<'_> {
    /// The stops of cues that `asked` is as the show stands now.
    pub(super) fn osc_stops(&self, asked: &Here) -> Vec<TransportAction> {
        let parsed = Parsed {
            workspace: None,
            path: String::new(),
            address: asked.address.clone(),
        };
        let resolved = resolve(&Standing(self), &parsed, &asked.args, &mut { MATCH_BUDGET });
        let actions = resolved.inputs.iter().filter_map(|input| match input {
            OscInput::Transport(action) => Some(action),
            _ => None,
        });
        actions.flat_map(stops_of_cues).collect()
    }

    pub(super) fn osc_here(
        &mut self,
        id: RequestId,
        here: Here,
        source: String,
        answer: &OscAnswer,
        to: &ReplyTx,
    ) {
        let aside = here.names_its_list();
        let asks = here.asks_live();
        let began = self.eng.config.stall_clock.now();
        if asks && !self.eng.osc_reads.has_time(began) {
            return fail(to, id, ErrorCode::CommandRefused, NO_TIME);
        }
        let Here { address, args } = here;
        let parsed = Parsed {
            workspace: None,
            path: String::new(),
            address,
        };
        let show = Standing(self);
        let resolved = resolve(&show, &parsed, &args, &mut { MATCH_BUDGET });
        let name = show.workspace_name().into_owned();
        if resolved.replies.iter().any(|r| r.status == STATUS_ERROR) {
            let text = "there is no such cue (or none at the playhead), or it does not take this";
            return fail(to, id, ErrorCode::NotFound, text);
        }
        if asks {
            let data = resolved.replies.into_iter().find_map(|reply| reply.data);
            if let Some(data) = data {
                let _ = answer.set(data);
            }
            let ended = self.eng.config.stall_clock.now();
            self.eng.osc_reads.took(began, ended);
            return reply(to, ok(id, None));
        }
        // One cue, or one list: at most one thing to do.
        let input = resolved.inputs.into_iter().next();
        if let Some(OscInput::ActiveList(list)) = input {
            self.go_to_list(list);
            return reply(to, ok(id, None));
        }
        // No command: nothing is edited, so nothing is saved, undone or told to the apps.
        if let Some(OscInput::Live { cue, values }) = input {
            let now = self.now();
            self.feed(Input::SetLive { cue, values }, now);
            return reply(to, ok(id, None));
        }
        // Of the list the operator is on, it is as any move of its playhead.
        let active = show.active_list();
        let aside = aside
            && matches!(&input, Some(OscInput::Transport(action)) if moved_list(action) != active);
        let message = input.and_then(|i| i.into_client_message(id));
        let Some(message) = message else {
            return reply(to, ok(id, None));
        };
        if matches!(message, ClientMessage::Transport { .. }) {
            let detail = crate::net::osc_trigger(&message, &name, self.doc.id);
            self.eng.observe_trigger(source, detail);
        }
        self.doc.moves_aside = aside;
        self.client(None, message, to);
        self.doc.moves_aside = false;
    }
}

/// The list whose playhead `action` moves.
fn moved_list(action: &TransportAction) -> Option<CueListId> {
    match action {
        TransportAction::SetPlayhead { list, .. }
        | TransportAction::PlayheadNext { list }
        | TransportAction::PlayheadPrevious { list }
        | TransportAction::PlayheadNextSequence { list }
        | TransportAction::PlayheadPreviousSequence { list } => Some(*list),
        _ => None,
    }
}
