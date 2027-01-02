// SPDX-License-Identifier: GPL-3.0-or-later

//! A running cue moved to another time of what its row counts (`TransportAction::Scrub`).

use openlab_core::{CueId, ScrubOf};

use super::DocCx;

impl DocCx<'_> {
    /// The `to` seconds of what `of` counts that `cue` is moved to, as the cue engine takes it:
    /// no further than its row goes. `None` if its row counts no such time now: it is not
    /// running, or has no known length.
    pub(super) fn scrub_point(
        &mut self,
        cue: CueId,
        to: f64,
        of: ScrubOf,
    ) -> Option<(f64, ScrubOf)> {
        // The cue engine has the post-wait itself.
        if of == ScrubOf::PostWait {
            return Some((to, of));
        }
        let rows = self.rows(self.eng.rendered());
        let show = rows.items.iter().find(|i| i.cue == cue);
        let item = show.or_else(|| rows.previews.iter().find(|i| i.cue == cue))?;
        match (of, item.remaining) {
            (ScrubOf::Action, Some(left)) => Some((to.min(item.elapsed + left), of)),
            (ScrubOf::Pass, None) if self.is_video(cue) => {
                let own = item.elapsed;
                let place = self.side_of(cue);
                let began = self.turned(place).pass_start(cue, own)?;
                Some((began + to, ScrubOf::Action))
            }
            // Of a file alone, whose place in it is known.
            (ScrubOf::Pass, None) => item.position.map(|_| (to, of)),
            _ => None,
        }
    }
}
