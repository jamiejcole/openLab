// SPDX-License-Identifier: GPL-3.0-or-later

//! What a message over OSC does to where the operator is: a GO, a playhead move, an action on the
//! selected cue or a write to it ([`Here`]). Worked out here, in the message's turn, by the dispatcher
//! the OSC side uses for all else, so it finds the playhead as the message before it left it.

use std::borrow::Cow;

use openlab_core::protocol::{ClientMessage, ErrorCode, RequestId, WireCueState};
use openlab_core::{CueId, CueListId, OscAccess, WorkspaceId};
use serde_json::{Value, json};

use super::inbox::reply;
use super::{DocCx, ReplyTx, fail, ok};
use crate::osc::{CueField, Here, MATCH_BUDGET, OscShow, Parsed, STATUS_ERROR, resolve, writes};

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

    fn cue_by_number(&self, _number: &str) -> Option<CueId> {
        None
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
            let text = "no cue is at the playhead, or it does not take this";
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
