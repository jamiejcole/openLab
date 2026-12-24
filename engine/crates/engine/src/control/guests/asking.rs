// SPDX-License-Identifier: GPL-3.0-or-later

//! Asking before a new computer is let in (NET-06; QLab 5 manual p. 104): one that gave the
//! right code waits on its link until the show computer's operator answers. Nothing waits for
//! that answer but the link: the show runs on, and no answer is never a yes.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use openlab_core::protocol::{AskingGuest, ErrorBody, ErrorCode, LogLevel};
use openlab_core::{CollabKey, CollabRights};

use super::super::{Control, Doc, Engine};
use super::JoinAnswer;
use super::seat::Join;

/// How long a new computer waits for an answer.
pub const ASK_WAIT: Duration = Duration::from_secs(300);
/// How long one that gave the code has to ask for a show.
const DOOR_WAIT: Duration = Duration::from_secs(60);

struct Ask {
    join: Join,
    since: Instant,
}

/// The computers that are not let in yet.
#[derive(Default)]
pub(super) struct Asking {
    /// Those that gave the right code and have not asked for a show, and when.
    at_the_door: BTreeMap<CollabKey, Instant>,
    asks: Vec<Ask>,
}

impl Asking {
    /// Those that ask for `doc`, or for a show without saying which.
    pub(super) fn at(&self, doc: &Doc) -> Vec<AskingGuest> {
        if !doc.sharing {
            return Vec::new();
        }
        let id = doc.model.ws().id;
        (self.asks.iter())
            .map(|ask| &ask.join.request)
            .filter(|asks| asks.workspace.is_none_or(|wanted| wanted == id))
            .map(|asks| AskingGuest {
                key: asks.key.clone(),
                name: asks.name.clone(),
                address: asks.address.clone(),
            })
            .collect()
    }
}

impl Engine {
    pub(super) fn set_ask_first(&mut self, on: bool) -> Result<(), ErrorBody> {
        if self.config.machine.collaboration.unasked == on {
            self.require_saveable()?;
            self.config.machine.collaboration.unasked = !on;
            self.save_machine();
            self.guests.changed = true;
        }
        Ok(())
    }
}

impl Control {
    fn guest_time(&self) -> Option<Instant> {
        let (config, _) = self.eng.guests.config.as_ref()?;
        Some(config.clock.now())
    }

    fn set_at_door(&mut self, key: &CollabKey, asking: bool) {
        if let Some((config, _)) = &self.eng.guests.config {
            config.book.set_asking(key, asking);
        }
    }

    /// A computer gave the right code: it is kept, or waits to be let in.
    pub(super) fn take_in(&mut self, key: &CollabKey, name: &str) -> Result<(), ErrorBody> {
        let machine = &self.eng.config.machine;
        if machine.collaboration.unasked || machine.guest_rights(key).is_some() {
            return self.keep_guest(key, name);
        }
        // Somebody would be asked for nothing.
        self.eng.require_saveable()?;
        if let Some(now) = self.guest_time() {
            self.eng.guests.asking.at_the_door.insert(key.clone(), now);
            self.set_at_door(key, true);
        }
        Ok(())
    }

    /// Answers a computer that asks for a show, or has the operator asked.
    pub(super) fn join_or_ask(&mut self, mut join: Join) {
        let key = &join.request.key;
        let asking = &mut self.eng.guests.asking;
        let new = asking.at_the_door.remove(key).is_some();
        if !new || self.eng.config.machine.guest_rights(key).is_some() {
            if new {
                self.set_at_door(&join.request.key.clone(), false);
            }
            let answer = self.join(&join);
            return join.answer(answer);
        }
        let Some(since) = self.guest_time() else {
            return;
        };
        join.ask();
        let request = &join.request;
        let text = format!(
            "\"{}\" ({}) asks to join: it waits to be let in",
            request.name, request.address
        );
        self.eng.log(LogLevel::Info, text);
        let guests = &mut self.eng.guests;
        // The same computer again: nobody is at its old link.
        (guests.asking.asks).retain(|ask| ask.join.request.key != join.request.key);
        guests.asking.asks.push(Ask { join, since });
        guests.changed = true;
    }

    /// Sends away whoever cannot be let in any more, and forgets those that went.
    pub(super) fn review_asking(&mut self) {
        let asking = &self.eng.guests.asking;
        if asking.asks.is_empty() && asking.at_the_door.is_empty() {
            return;
        }
        let Some(now) = self.guest_time() else {
            return;
        };
        let shared = |ask: &Ask| {
            let wanted = ask.join.request.workspace;
            let is = |d: &Doc| wanted.is_none_or(|id| d.model.ws().id == id);
            self.docs.iter().any(|d| d.sharing && is(d))
        };
        let refusal = |ask: &Ask| {
            if !shared(ask) {
                Some((ErrorCode::NoAccess, "that show is not shared any more"))
            } else if now.saturating_duration_since(ask.since) >= ASK_WAIT {
                Some((
                    ErrorCode::NobodyAnswered,
                    "nobody at the show computer answered",
                ))
            } else {
                None
            }
        };
        let over: Vec<(CollabKey, Option<_>)> = (asking.asks.iter())
            .map(|ask| (ask, refusal(ask)))
            .filter(|(ask, refusal)| refusal.is_some() || ask.join.is_gone())
            .map(|(ask, refusal)| (ask.join.request.key.clone(), refusal))
            .collect();
        for (key, refusal) in over {
            if let Some(join) = self.asked_no_more(&key)
                && let Some((code, why)) = refusal
            {
                join.answer(JoinAnswer::Refused(ErrorBody::new(code, why)));
            }
        }
        let door = &mut self.eng.guests.asking.at_the_door;
        let late: Vec<CollabKey> = (door.iter())
            .filter(|(_, since)| now.saturating_duration_since(**since) >= DOOR_WAIT)
            .map(|(key, _)| key.clone())
            .collect();
        for key in late {
            self.eng.guests.asking.at_the_door.remove(&key);
            self.set_at_door(&key, false);
        }
    }

    /// Takes the question about `key` away.
    fn asked_no_more(&mut self, key: &CollabKey) -> Option<Join> {
        let guests = &mut self.eng.guests;
        let asks = &mut guests.asking.asks;
        let at = asks.iter().position(|a| a.join.request.key == *key)?;
        let join = asks.remove(at).join;
        guests.changed = true;
        self.set_at_door(key, false);
        Some(join)
    }

    /// The operator's answer: `rights` let it in, `None` turns it away.
    pub(super) fn answer_guest(
        &mut self,
        key: &CollabKey,
        rights: Option<CollabRights>,
    ) -> Result<(), ErrorBody> {
        let asks = &self.eng.guests.asking.asks;
        let ask = asks.iter().find(|a| a.join.request.key == *key);
        let Some(request) = ask.map(|a| a.join.request.clone()) else {
            let text = "that computer is not waiting any more";
            return Err(ErrorBody::new(ErrorCode::NotFound, text));
        };
        if let Some(rights) = rights {
            // Refused, it waits on.
            self.keep_guest(key, &request.name)?;
            let _ = (self.eng.config.machine).set_guest_rights(key, rights.consistent());
            self.eng.guests_kept();
        }
        let who = format!("\"{}\" ({})", request.name, request.address);
        let done = if rights.is_some() {
            "let in"
        } else {
            "turned away"
        };
        self.eng.log(LogLevel::Info, format!("{who} was {done}"));
        if let Some(join) = self.asked_no_more(key) {
            let answer = match rights {
                Some(_) => self.join(&join),
                None => JoinAnswer::Refused(ErrorBody::new(
                    ErrorCode::NotLetIn,
                    "the show computer did not let this computer in",
                )),
            };
            join.answer(answer);
        }
        Ok(())
    }
}
