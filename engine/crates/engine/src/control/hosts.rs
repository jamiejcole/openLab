// SPDX-License-Identifier: GPL-3.0-or-later

//! The show computers this one has joined (NET-06), kept in this machine's settings, and what
//! else the relay (`net::collab`) asks the control loop for. Their shows are not here: nothing of
//! one is ever on the control thread.

use openlab_core::CollabHost;
use openlab_core::protocol::{
    ErrorBody, ErrorCode, OkBody, Outcome, Request, RequestId, ResultData, ServerMessage,
};
use tokio::sync::oneshot;

use super::inbox::reply;
use super::{Control, DocId, ReplyTx, fail, failed, ok};

/// From the relay.
#[derive(Debug)]
pub enum HostMail {
    /// Which computers were joined before.
    Known(oneshot::Sender<Vec<CollabHost>>),
    /// One was joined: it is the latest.
    Joined(CollabHost),
    /// An id for a remote show, from the row the shows opened here take theirs from. Dropped
    /// unanswered: there is none.
    NewDoc(oneshot::Sender<DocId>),
}

impl Control {
    pub(super) fn host_mail(&mut self, mail: HostMail) {
        match mail {
            HostMail::Known(answer) => {
                let _ = answer.send(self.eng.config.machine.collaboration.hosts.clone());
            }
            HostMail::Joined(host) => {
                // Its name was checked on the link and its address when it was typed.
                if self.eng.config.machine.remember_host(host).is_ok() {
                    self.eng.save_machine();
                }
            }
            HostMail::NewDoc(answer) => {
                if let Some(doc) = self.eng.take_doc_id() {
                    let _ = answer.send(doc);
                }
            }
        }
    }

    /// `list_hosts`, `forget_host` and `find_shows`; `false`: another request, or this engine joins no shows.
    pub(super) fn hosts_request(&mut self, id: RequestId, request: &Request, to: &ReplyTx) -> bool {
        if !self.eng.config.joins_shows {
            return false;
        }
        match request {
            Request::ListHosts => {
                let hosts = self.eng.config.machine.collaboration.hosts.clone();
                let outcome = Outcome::Ok(OkBody {
                    revision: None,
                    data: Some(ResultData::Hosts { hosts }),
                });
                reply(to, ServerMessage::Result { id, outcome });
            }
            Request::FindShows { again } => {
                let Some(finder) = &self.eng.config.finder else {
                    return false;
                };
                let hosts = self.eng.config.machine.collaboration.hosts.iter();
                let (shows, state) = finder.look(hosts.map(|h| h.key.clone()).collect(), *again);
                let outcome = Outcome::Ok(OkBody {
                    revision: None,
                    data: Some(ResultData::FoundShows { shows, state }),
                });
                reply(to, ServerMessage::Result { id, outcome });
            }
            Request::ForgetHost { key } => {
                let answer = self.eng.require_saveable().and_then(|()| {
                    if self.eng.config.machine.forget_host(key) {
                        self.eng.save_machine();
                        Ok(())
                    } else {
                        let text = "that computer is not in the list";
                        Err(ErrorBody::new(ErrorCode::NotFound, text))
                    }
                });
                reply(to, answer.map_or_else(|e| failed(id, e), |()| ok(id, None)));
            }
            _ => return false,
        }
        true
    }

    /// A request about this computer on a connection bound to another computer's show; what is
    /// about a show opened here is refused.
    pub(super) fn beside_a_remote_show(
        &mut self,
        message: openlab_core::protocol::ClientMessage,
        to: &ReplyTx,
    ) -> super::Flow {
        match self.app_scope_alone(message, to) {
            Ok(flow) => flow,
            Err(message) => {
                if let Some(id) = message.request_id() {
                    let text = "only the show computer can do that";
                    fail(to, id, ErrorCode::HostOnly, text);
                }
                super::Flow::Continue
            }
        }
    }
}
