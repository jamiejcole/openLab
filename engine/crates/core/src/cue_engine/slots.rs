// SPDX-License-Identifier: GPL-3.0-or-later

//! The cues' runtimes, with what the last look through all of them found, for as long as none has
//! been touched since: a message that changes nothing then costs no look at every running cue.

use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};

use crate::model::CueId;

use super::run::Slot;
use super::time::SampleTime;

#[derive(Clone, Debug, Default)]
pub(super) struct Slots {
    all: BTreeMap<CueId, Slot>,
    /// No timer expires before this sample.
    pub quiet_until: Option<SampleTime>,
    /// No group is left running with no busy child.
    pub groups_settled: bool,
}

impl Slots {
    /// What was found holds no more: a cue may have been touched, or moved in the workspace.
    pub fn forget(&mut self) {
        self.quiet_until = None;
        self.groups_settled = false;
    }
}

impl Deref for Slots {
    type Target = BTreeMap<CueId, Slot>;

    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

impl DerefMut for Slots {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.forget();
        &mut self.all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reading keeps what the last look found; a runtime that may have been touched does not.
    #[test]
    fn what_was_found_is_forgotten_once_a_runtime_is_borrowed_to_change() {
        let mut slots = Slots {
            quiet_until: Some(5),
            groups_settled: true,
            ..Slots::default()
        };
        assert!(slots.is_empty() && slots.values().next().is_none());
        assert_eq!((slots.quiet_until, slots.groups_settled), (Some(5), true));
        assert!(slots.values_mut().next().is_none());
        assert_eq!((slots.quiet_until, slots.groups_settled), (None, false));
    }
}
