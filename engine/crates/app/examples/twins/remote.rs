// SPDX-License-Identifier: GPL-3.0-or-later

//! The steps of the collaboration scenarios: messages another computer's link would bring, given
//! to the window's store, and the Connect to Show window with answers of its own.

use eframe::egui::{Key, Modifiers, Role};
use egui_kittest::kittest::Queryable as _;
use openlab_app::client::Failure;
use openlab_app::strings::{self, collab as words};
use openlab_core::protocol::{ErrorBody, ErrorCode, ServerMessage, SharedShow};
use openlab_core::{CollabHost, WorkspaceId};
use serde_json::{Value, json};

use super::Run;

impl Run<'_> {
    /// Carries out a step of these; false when it is none.
    pub fn remote_step(&mut self, step: &Value, action: &str, value: &Value) -> bool {
        let id = value.as_str().unwrap_or("");
        match action {
            "receive" => self.receive(step, value),
            "focus" if id == "connect" => {
                let hosts = json!([
                    { "key": "a".repeat(64), "name": "Booth", "address": "192.168.1.20:53100" },
                    {
                        "key": "b".repeat(64),
                        "name": "The rehearsal room's old computer beside the piano",
                        "address": "rehearsal-room.local:53100"
                    }
                ]);
                let hosts: Vec<CollabHost> = serde_json::from_value(hosts).unwrap();
                let connect = &mut self.s.h.state_mut().connect;
                connect.open = true;
                connect.hosts = hosts;
                self.s.settle();
                self.focus = "connect".into();
                self.note("focus connect (drawn over the workspace window)".into());
            }
            "type" if id == "connect-address" || id == "connect-code" => {
                let name = if id == "connect-address" {
                    words::ADDRESS
                } else {
                    words::CODE
                };
                let field = (self.s.h).query_by_role_and_label(Role::TextInput, name);
                let Some(at) = field.map(|n| n.rect().center()) else {
                    self.skip(step, "the field is not shown");
                    return true;
                };
                self.s.click_at(at, Modifiers::NONE);
                self.s.key_unanswered(Modifiers::COMMAND, Key::A);
                self.s.type_text(step["text"].as_str().unwrap_or(""));
                self.s.frame();
                self.note(format!("type {name} {}", step["text"]));
            }
            "click" if id == "connect-connect" => {
                self.answer_join();
                self.s.settle();
                self.note("connect, answered by the runner".into());
            }
            "confirm" if id == "final_delete" => {
                self.s.key(Modifiers::COMMAND, Key::A);
                self.s.key(Modifiers::COMMAND, Key::Backspace);
                self.note("delete every cue".into());
            }
            _ => return false,
        }
        true
    }

    fn receive(&mut self, step: &Value, message: &Value) {
        let Ok(message) = serde_json::from_value::<ServerMessage>(message.clone()) else {
            return self.skip(step, "not a message");
        };
        let key = self.s.window().key;
        let doc = self.s.h.state_mut().client.doc_mut(key).unwrap();
        // The list of open workspaces names the computer of a joined one.
        if let ServerMessage::RemoteShow { state } = &message {
            doc.store.host = Some(state.host.clone());
        }
        doc.receive(message);
        self.s.settle();
        self.note(format!("receive {}", step["receive"]["type"]));
    }

    /// As the Mac's runner answers: by the address typed.
    fn answer_join(&mut self) {
        let connect = &mut self.s.h.state_mut().connect;
        let address = connect.address.clone();
        let refusal = |code| {
            let body = ErrorBody {
                version: Some("0.2.0".into()),
                ..ErrorBody::new(code, String::new())
            };
            let text = words::join_refused(&body, &address);
            text.unwrap_or_else(|| strings::failure(&Failure::Engine(body)))
        };
        let code = match connect.address.as_str() {
            "several" => {
                connect.shows = vec![SharedShow {
                    workspace_id: WorkspaceId(uuid::Uuid::from_u128(1)),
                    name: "Hamlet".into(),
                }];
                connect.message = Some((words::SEVERAL.to_owned(), false));
                return;
            }
            "other-version" => ErrorCode::OtherVersion,
            "nobody" => ErrorCode::HostUnreachable,
            _ if connect.code.is_empty() => ErrorCode::CodeNeeded,
            _ => ErrorCode::WrongCode,
        };
        connect.message = Some((refusal(code), true));
    }
}
