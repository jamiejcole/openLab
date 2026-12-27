// SPDX-License-Identifier: GPL-3.0-or-later

//! The steps of the collaboration scenarios: messages another computer's link would bring, given
//! to the window's store, and the Connect to Show window with answers of its own.

use eframe::egui::{self, Key, Modifiers, Role};
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use openlab_app::client::Failure;
use openlab_app::strings::{self, collab as words};
use openlab_core::protocol::{ErrorBody, ErrorCode, ServerMessage, SharedShow};
use openlab_core::{CollabHost, FindState, FoundShow, ShowTag, WorkspaceId};
use serde_json::{Value, json};

use super::Run;

/// As the Mac's runner has them.
fn found_shows() -> Vec<FoundShow> {
    let show = |n: u8, name: &str, computer: &str, address: &str, known, other_version| FoundShow {
        tag: ShowTag::from_bytes([n; ShowTag::BYTES]),
        name: name.into(),
        computer: computer.into(),
        address: address.into(),
        known,
        other_version,
    };
    let long = "The rehearsal room's old computer beside the piano";
    vec![
        show(1, "Hamlet", "Booth", "192.168.1.20", true, false),
        show(2, "Hamlet (2)", "Booth", "192.168.1.20", true, false),
        show(
            3,
            "Midsummer Night's Dream, second cast",
            long,
            "192.168.1.31",
            false,
            true,
        ),
        show(
            4,
            "Winter Concert",
            "Stage left",
            "192.168.1.44",
            false,
            false,
        ),
    ]
}

impl Run<'_> {
    /// Carries out a step of these; false when it is none.
    pub fn remote_step(&mut self, step: &Value, action: &str, value: &Value) -> bool {
        let id = value.as_str().unwrap_or("");
        // The Mac's runner closes a menu at the next step.
        let key = self.s.window().key;
        let doc = self.s.h.state().client.doc(key);
        let remote = doc.is_some_and(|doc| doc.is_remote());
        if remote && action != "shot" && egui::Popup::is_any_open(&self.s.h.ctx) {
            self.s.key_unanswered(Modifiers::NONE, Key::Escape);
            self.s.settle();
        }
        match action {
            "open_menu" if id == "remote-strip-rights" => {
                let rights = [strings::collab::RIGHTS_SHOW_MODE, "View"];
                let at = self.s.h.query_all_by_role(Role::Button).find_map(|n| {
                    let label = n.accesskit_node().label().unwrap_or_default();
                    let on_strip = n.rect().top() < 60.0 && n.rect().left() > 300.0;
                    (on_strip && rights.iter().any(|r| label.starts_with(r)))
                        .then(|| n.rect().center())
                });
                let Some(at) = at else {
                    self.skip(step, "the rights are not drawn");
                    return true;
                };
                self.s.click_at(at, Modifiers::NONE);
                self.s.settle();
                self.note("open the rights' menu".into());
            }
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
                connect.found = found_shows();
                connect.find = FindState::Looking;
                // What the run's own engine finds would take their place.
                connect.look_at = f64::INFINITY;
                self.s.settle();
                self.focus = "connect".into();
                self.note("focus connect (drawn over the workspace window)".into());
            }
            // How the search goes with nothing found.
            "find_state" => {
                let connect = &mut self.s.h.state_mut().connect;
                connect.found.clear();
                connect.find = serde_json::from_value(value.clone()).unwrap();
                self.s.settle();
                self.note(format!("find_state {value}"));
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
            "confirm" if id == "forget_host" => {
                let connect = &mut self.s.h.state_mut().connect;
                let host = connect.hosts[0].clone();
                connect.forgetting = Some((host.key, host.name, 1));
                self.s.settle();
                self.note("ask before Booth is forgotten".into());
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
