// SPDX-License-Identifier: GPL-3.0-or-later

//! Collaboration (NET-06): what a guest, a person at another computer working on this
//! computer's show, may do to it and see of it. Pure decisions; the engine asks them.

mod pairing;

pub use pairing::*;

use crate::osc_access::{OscRight, OscRights};

/// What a guest may do: QLab 5's three rights (manual p. 327), which OSC passcodes have too.
/// View is to watch, and to flag cues and write their notes; Edit and Control need it.
pub type CollabRights = OscRights;
/// One of the [`CollabRights`].
pub type CollabRight = OscRight;

/// The rights of a computer that joins for the first time.
pub const NEW_GUEST_RIGHTS: CollabRights = CollabRights {
    view: true,
    edit: false,
    control: false,
};

#[cfg(test)]
mod tests;
