// SPDX-License-Identifier: GPL-3.0-or-later

//! What the app asks of the system while a show of this computer runs, as the macOS app does: that the
//! keys stay with openLab in Show Mode, and that the app is not slowed down when its windows are covered.
//! A refusal is said once in the footers and never keeps anything from playing.

use std::io;
use std::sync::mpsc;

use openlab_adapters::key_hold::{self, KeyHold};

use super::App;
use crate::session::Waker;
use crate::strings;

/// What is wanted of the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wanted {
    /// The keys that switch away are held: a workspace is in Show Mode and the Preferences tick is on.
    pub keys: bool,
    /// The app is not to be slowed down: a workspace is in Show Mode or a cue runs. The tick has no part in it.
    pub awake: bool,
}

/// An open workspace, as far as this goes.
#[derive(Clone, Copy, Debug)]
pub struct Show {
    /// Another computer's show, joined from here: its Show Mode takes nothing from this computer.
    pub remote: bool,
    pub show_mode: bool,
    pub running: bool,
}

pub fn wanted(shows: impl Iterator<Item = Show>, tick: bool) -> Wanted {
    let mut out = Wanted::default();
    for show in shows.filter(|s| !s.remote) {
        out.keys |= show.show_mode && tick;
        out.awake |= show.show_mode || show.running;
    }
    out
}

/// Starts holding the keys: `Err` where that cannot be, and a refusal that comes later goes to the sender.
type HoldKeys = Box<dyn FnMut(mpsc::Sender<String>, Waker) -> io::Result<KeyHold>>;
/// Asks the system not to slow the app down, or leaves it to the system again.
type LeaveThrottling = Box<dyn FnMut(bool) -> io::Result<()>>;

/// What the system was asked for, and what it holds.
pub struct Hold {
    asked: Wanted,
    keys: Option<KeyHold>,
    refusals: (mpsc::Sender<String>, mpsc::Receiver<String>),
    /// The refusals said already.
    said: Vec<String>,
    hold_keys: HoldKeys,
    leave_throttling: LeaveThrottling,
}

impl Default for Hold {
    fn default() -> Self {
        Self::with(
            Box::new(|refusals, wake| {
                key_hold::hold(move |e| {
                    let _ = refusals.send(strings::keys_not_held(&e));
                    wake();
                })
            }),
            Box::new(openlab_adapters::leave_power_throttling),
        )
    }
}

impl Hold {
    /// One that asks these instead of the system (a test).
    pub fn with(hold_keys: HoldKeys, leave_throttling: LeaveThrottling) -> Self {
        Self {
            asked: Wanted::default(),
            keys: None,
            refusals: mpsc::channel(),
            said: Vec::new(),
            hold_keys,
            leave_throttling,
        }
    }

    /// What the system was last asked for.
    pub fn asked(&self) -> Wanted {
        self.asked
    }

    fn ask(&mut self, wanted: Wanted, wake: &Waker) {
        let before = std::mem::replace(&mut self.asked, wanted);
        if wanted.awake != before.awake
            && let Err(e) = (self.leave_throttling)(wanted.awake)
        {
            let _ = self.refusals.0.send(strings::may_be_slowed(&e));
        }
        if !wanted.keys {
            self.keys = None;
        } else if !before.keys {
            match (self.hold_keys)(self.refusals.0.clone(), wake.clone()) {
                Ok(held) => self.keys = Some(held),
                Err(e) => {
                    let _ = self.refusals.0.send(strings::keys_not_held(&e));
                }
            }
        }
    }

    /// The refusals not said yet.
    fn refused(&mut self) -> Vec<String> {
        let mut new: Vec<String> = self.refusals.1.try_iter().collect();
        new.retain(|why| !self.said.contains(why));
        new.dedup();
        self.said.extend(new.iter().cloned());
        new
    }
}

impl App {
    /// Asks the system for what the open workspaces and the Preferences tick now want. Once the session is
    /// over it is for nothing.
    pub(super) fn hold_show(&mut self) {
        let shows = self.client.docs().iter().map(|doc| Show {
            remote: doc.is_remote(),
            show_mode: doc.show_mode(),
            running: doc.store.active().next().is_some(),
        });
        let wanted = match self.ended {
            true => Wanted::default(),
            false => wanted(shows, self.prefs.hold_keys()),
        };
        if wanted != self.hold.asked {
            self.hold.ask(wanted, &self.wake);
        }
        for why in self.hold.refused() {
            let ours: Vec<_> = (self.client.docs().iter())
                .filter(|d| !d.is_remote())
                .map(|d| d.key)
                .collect();
            for key in ours {
                self.notice(key, why.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The macOS app decides the same: `AppControllerTests`.
    #[test]
    fn the_keys_and_the_pace_are_held_for_shows_of_this_computer_alone() {
        let show = |show_mode, running| Show {
            remote: false,
            show_mode,
            running,
        };
        let joined = Show {
            remote: true,
            ..show(true, true)
        };
        let of = |shows: &[Show], tick| {
            let w = wanted(shows.iter().copied(), tick);
            (w.keys, w.awake)
        };
        assert_eq!(of(&[], true), (false, false));
        assert_eq!(of(&[show(false, false)], true), (false, false));
        assert_eq!(of(&[show(false, true)], true), (false, true));
        assert_eq!(of(&[show(true, false)], true), (true, true));
        // Whichever of them is in Show Mode; the tick is about the keys alone.
        assert_eq!(
            of(&[show(false, false), show(true, false)], true),
            (true, true)
        );
        assert_eq!(of(&[show(true, false)], false), (false, true));
        assert_eq!(of(&[joined], true), (false, false));
        assert_eq!(of(&[joined, show(false, false)], true), (false, false));
    }
}
