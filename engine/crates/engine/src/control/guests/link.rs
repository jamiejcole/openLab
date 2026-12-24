// SPDX-License-Identifier: GPL-3.0-or-later

//! The control loop and the link other computers join through (`net::collab`): the link asks who
//! may join and has new computers kept; the loop says when to listen and whom to let go. The link
//! decides neither, and nothing here waits for it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Sender;
use openlab_core::protocol::SharedShow;
use openlab_core::{CollabKey, MachineSettings};

use super::super::inbox::Inbox;
use super::{GuestDoor, GuestMail};
use crate::net::collab::{
    Admission, Broadcasts, Bye, HostState, Listener, ListenerConfig, People, Shows,
};

/// How long a computer that gave the right code waits to be kept in this machine's settings.
const REMEMBER_WAIT: Duration = Duration::from_secs(5);

/// What the control loop asks of the link: [`Listener`]; tests have a stand-in. Every method
/// returns at once except `stop`.
pub trait HostLink: Send + Sync {
    /// The port to listen on; `None`: closed, and every link ended.
    fn set(&self, port: Option<u16>);
    fn state(&self) -> HostState;
    fn code_expires_in(&self) -> Option<Duration>;
    fn let_go(&self, key: &CollabKey, why: Bye);
    /// The shows that are shared now, for computers looking for some.
    fn announce(&self, shows: Vec<SharedShow>);
    /// Waits at most [`crate::net::collab::STOP_WAIT`].
    fn stop(&self);
}

impl HostLink for Listener {
    fn set(&self, port: Option<u16>) {
        Self::set(self, port);
    }

    fn state(&self) -> HostState {
        Self::state(self)
    }

    fn code_expires_in(&self) -> Option<Duration> {
        Self::code_expires_in(self)
    }

    fn let_go(&self, key: &CollabKey, why: Bye) {
        Self::let_go(self, key, why);
    }

    fn announce(&self, shows: Vec<SharedShow>) {
        Self::announce(self, shows);
    }

    fn stop(&self) {
        Self::stop(self);
    }
}

/// The computers this machine's settings hold and whether each may watch, for the link's thread
/// to read without the control loop.
#[derive(Clone, Debug, Default)]
pub(super) struct Book(Arc<Mutex<BTreeMap<CollabKey, bool>>>);

impl Book {
    /// Takes over what the settings say now.
    pub(super) fn follow(&self, machine: &MachineSettings) {
        let known = machine.collaboration.guests.iter();
        *crate::lock(&self.0) = known
            .map(|(key, guest)| (key.clone(), guest.rights.consistent().view))
            .collect();
    }

    fn admission(&self, key: &CollabKey) -> Admission {
        match crate::lock(&self.0).get(key) {
            None => Admission::Unknown,
            Some(false) => Admission::NoAccess,
            Some(true) => Admission::Welcome,
        }
    }
}

/// A computer that gave the right code, to be kept.
#[derive(Debug)]
pub struct Remember {
    pub(super) key: CollabKey,
    pub(super) name: String,
    pub(super) answer: Sender<Result<(), String>>,
}

impl People for GuestDoor {
    fn admission(&self, key: &CollabKey) -> Admission {
        self.book.admission(key)
    }

    /// Has the control loop, whose settings they are, keep it: a new computer may watch, a known
    /// one keeps the rights it has.
    fn remember(&self, key: &CollabKey, name: &str) -> Result<(), String> {
        let (answer, kept) = crossbeam_channel::bounded(1);
        let _ = self.inbox.send(Inbox::Guest(GuestMail::Remember(Remember {
            key: key.clone(),
            name: name.to_owned(),
            answer,
        })));
        kept.recv_timeout(REMEMBER_WAIT)
            .unwrap_or_else(|_| Err("the engine did not answer".into()))
    }
}

impl GuestDoor {
    /// What a [`Listener`] for this control loop is made with. Its pings carry the clock the ages
    /// of guests' messages are measured on. `broadcasts`: this engine's.
    pub fn listener_config(
        &self,
        key_file: PathBuf,
        name: String,
        broadcasts: Broadcasts,
    ) -> ListenerConfig {
        let (news, clock) = (self.inbox.clone(), self.clock.clone());
        let mut config = ListenerConfig::new(
            key_file,
            name,
            Arc::new(self.clone()),
            self.inbox.clone(),
            Arc::new(move || {
                let _ = news.send(Inbox::Guest(GuestMail::LinkChanged));
            }),
        );
        config.clock = Arc::new(move || clock.elapsed());
        config.shows = Some(Shows {
            door: self.clone(),
            broadcasts,
        });
        config
    }
}
