// SPDX-License-Identifier: GPL-3.0-or-later

//! What the app asks of the system while a show of this computer runs, as the macOS app does: that it is
//! not slowed down when its windows are covered. A refusal is said once in the footers and never keeps
//! anything from playing.

use std::io;

use super::App;
use crate::strings;

/// An open workspace, as far as this goes.
#[derive(Clone, Copy, Debug)]
pub struct Show {
    /// Another computer's show, joined from here: it asks nothing of this computer.
    pub remote: bool,
    pub show_mode: bool,
    pub running: bool,
}

/// Whether the app is not to be slowed down: a workspace is in Show Mode or a cue runs.
pub fn wanted(mut shows: impl Iterator<Item = Show>) -> bool {
    shows.any(|s| !s.remote && (s.show_mode || s.running))
}

/// Asks the system not to slow the app down, or leaves it to the system again.
type LeaveThrottling = Box<dyn FnMut(bool) -> io::Result<()>>;

/// What the system was asked for.
pub struct Hold {
    awake: bool,
    /// A refusal was said already.
    said: bool,
    leave_throttling: LeaveThrottling,
}

impl Default for Hold {
    fn default() -> Self {
        Self::with(Box::new(openlab_adapters::leave_power_throttling))
    }
}

impl Hold {
    /// One that asks this instead of the system (a test).
    pub fn with(leave_throttling: LeaveThrottling) -> Self {
        Self {
            awake: false,
            said: false,
            leave_throttling,
        }
    }

    /// Whether the system was last asked not to slow the app down.
    pub fn asked(&self) -> bool {
        self.awake
    }
}

impl App {
    /// Asks the system for what the open workspaces now want. Once the session is over it is for nothing.
    pub(super) fn hold_show(&mut self) {
        let shows = self.client.docs().iter().map(|doc| Show {
            remote: doc.is_remote(),
            show_mode: doc.show_mode(),
            running: doc.store.active().next().is_some(),
        });
        let awake = !self.ended && wanted(shows);
        if awake == self.hold.awake {
            return;
        }
        self.hold.awake = awake;
        let Err(e) = (self.hold.leave_throttling)(awake) else {
            return;
        };
        if std::mem::replace(&mut self.hold.said, true) {
            return;
        }
        let ours: Vec<_> = (self.client.docs().iter())
            .filter(|d| !d.is_remote())
            .map(|d| d.key)
            .collect();
        for key in ours {
            self.notice(key, strings::may_be_slowed(&e));
        }
    }
}
