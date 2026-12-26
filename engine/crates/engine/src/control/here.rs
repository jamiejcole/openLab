// SPDX-License-Identifier: GPL-3.0-or-later

//! What a message over OSC does to where the operator is: a GO, a playhead move, an action on the
//! selected cue or a write to it ([`Here`]). Worked out here, in the message's turn, by the dispatcher
//! the OSC side uses for all else, so it finds the playhead as the message before it left it.

use std::borrow::Cow;
use std::ops::ControlFlow;

use openlab_core::protocol::{ClientMessage, ErrorCode, RequestId, TransportAction, WireCueState};
use openlab_core::{CueId, CueListId, CueProperty, CueState, OscAccess, WorkspaceId};
use serde_json::{Value, json};

use super::hush::stops_of_cues;
use super::inbox::reply;
use super::{DocCx, ReplyTx, fail, ok};
use crate::osc::{
    CueField, Here, MATCH_BUDGET, OscInput, OscShow, Parsed, STATUS_ERROR, Setting, Target,
    resolve, writes,
};

/// The show as it is, as far as a [`Here`] asks.
struct Standing<'a, 'b>(&'a DocCx<'b>);

impl OscShow for Standing<'_, '_> {
    fn workspace_id(&self) -> WorkspaceId {
        self.0.doc.model.ws().id
    }

    fn workspace_name(&self) -> Cow<'_, str> {
        let path = self.0.doc.show_path.as_ref().map(|p| p.to_string_lossy());
        let name = &self.0.doc.model.ws().name;
        openlab_core::workspace_shown_name(name, path.as_deref()).into()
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
        let runs = |state: CueState| {
            writes::is_running(Some(state.into())) || include_paused && state == CueState::Paused
        };
        let states = self.0.doc.model.engine().shown_states();
        states.filter(|(_, s)| runs(*s)).map(|(c, _)| c).collect()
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

    /// Of what is read, only the states: what Pause or Resume Selected goes by.
    fn cue_property(&self, id: CueId, field: CueField) -> Option<Value> {
        let state = WireCueState::from(self.0.doc.model.engine().shown_state(id));
        Some(json!(match field {
            CueField::IsRunning => writes::is_running(Some(state)),
            CueField::IsPaused => state == WireCueState::Paused,
            CueField::IsBroken => state == WireCueState::Broken,
            _ => return None,
        }))
    }

    fn new_target(&self, id: CueId, field: CueField, text: &str) -> Option<Option<CueId>> {
        writes::new_target(self.0.doc.model.ws(), id, field, text)
    }

    fn worked_out(&self, id: CueId, field: CueField, to: Setting) -> Option<CueProperty> {
        writes::worked_out(self.0.doc.model.ws(), id, field, to)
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

    pub(super) fn osc_here(&mut self, id: RequestId, here: Here, source: String, to: &ReplyTx) {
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
        // One cue, or one list: at most one thing to do.
        let message = (resolved.inputs.into_iter().next()).and_then(|i| i.into_client_message(id));
        let Some(message) = message else {
            return reply(to, ok(id, None));
        };
        if matches!(message, ClientMessage::Transport { .. }) {
            let detail = crate::net::osc_trigger(&message, &name, self.doc.id);
            self.eng.observe_trigger(source, detail);
        }
        self.client(None, message, to);
    }
}
