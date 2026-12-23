// SPDX-License-Identifier: GPL-3.0-or-later

//! The effects of a playing cue (AUD-16).

use crate::effects::Effect;

/// Whether some effect of `effects` is heard: on, and one openLab has.
pub(super) fn any_on(effects: &[Effect]) -> bool {
    effects.iter().any(|e| e.on && e.kind().is_some())
}
