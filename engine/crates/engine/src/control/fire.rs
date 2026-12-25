// SPDX-License-Identifier: GPL-3.0-or-later

//! What one incoming event (a hotkey, a MIDI message, a second of the clock, a frame of timecode)
//! fires in a workspace: the one place that decides it. The workspace's own control wins over a list
//! on the same event, lists go before cues, and no cue is triggered twice (core `event.rs`).

use openlab_core::protocol::{RuntimeChange, TransportAction};
use openlab_core::{CueId, CueListId, Input, MAX_CART_LOADS, OscControlAction, SampleTime};

use super::auditions::MAX_AUDITIONS;
use super::{DocCx, Engine, notice};

/// Everything in the workspace one event matches.
#[derive(Default)]
pub(super) struct Fired {
    /// The workspace's own controls.
    pub controls: Vec<OscControlAction>,
    pub lists: Vec<CueListId>,
    pub cues: Vec<CueId>,
    pub released_lists: Vec<CueListId>,
    pub released: Vec<CueId>,
}

impl Fired {
    pub fn is_nothing(&self) -> bool {
        self.controls.is_empty()
            && self.lists.is_empty()
            && self.cues.is_empty()
            && self.released_lists.is_empty()
            && self.released.is_empty()
    }
}

impl DocCx<'_> {
    /// Carries out one event.
    pub(super) fn fire(&mut self, event: Fired, now: SampleTime) {
        self.fire_with(event, now, |_, _| {}, |_, _| {});
    }

    /// [`Self::fire`], with a word before each list and cue it starts.
    pub(super) fn fire_with(
        &mut self,
        event: Fired,
        now: SampleTime,
        mut on_list: impl FnMut(&mut Self, CueListId),
        mut on_cue: impl FnMut(&mut Self, CueId),
    ) {
        let mut event = event;
        if self.is_stopped_since() {
            // What it lets go of is stopped as well.
            (event.released_lists, event.released) = Default::default();
            if !(event.lists.is_empty() && event.cues.is_empty()) {
                (event.lists, event.cues) = Default::default();
                self.tell_called_off();
            }
        }
        self.feed(Input::EventBegins, now);
        let controlled = !event.controls.is_empty();
        for control in event.controls {
            self.midi_control(control, now);
        }
        for list in event.lists {
            // One message is one GO: the workspace's control is it, as a workspace key is.
            if controlled {
                self.trigger_clash(list);
                continue;
            }
            on_list(self, list);
            self.transport(TransportAction::StartList { list }, now);
        }
        for list in event.released_lists {
            self.transport(TransportAction::ListTriggerReleased { list }, now);
        }
        for cue in event.cues {
            self.start_in_event(cue, now, &mut on_cue);
        }
        for cue in event.released {
            if !self.doc.model.engine().event_touched(cue) {
                self.transport(TransportAction::TriggerReleased { cue }, now);
            }
        }
        self.feed(Input::EventEnds, now);
    }

    /// Starts `cue` unless the event under way has started or stopped it already.
    pub(super) fn start_in_event(
        &mut self,
        cue: CueId,
        now: SampleTime,
        on_cue: &mut impl FnMut(&mut Self, CueId),
    ) {
        if self.doc.model.engine().event_touched(cue) {
            return;
        }
        on_cue(self, cue);
        self.transport(
            TransportAction::Start {
                cue,
                audition: false,
            },
            now,
        );
    }

    /// A list's own MIDI trigger is also a workspace control's message: it did not start.
    fn trigger_clash(&mut self, list: CueListId) {
        let message = format!(
            "{} was not started: its MIDI trigger is also a MIDI control of the workspace, \
             which wins; give one of them another message",
            self.list_label(list)
        );
        self.observe_midi_warning("list trigger".to_owned(), message.clone());
        if self.doc.clashes_told.insert(list) {
            self.runtime(vec![RuntimeChange::Warning {
                warning: notice("list_trigger_clash", message, None),
            }]);
        }
    }
}

impl Engine {
    /// The most cues a start of a cart may load now. All open shows share [`MAX_CART_LOADS`], and
    /// half the open-stream limit is left alone whatever is open, for the starts to come.
    pub(super) fn cart_room(&self) -> usize {
        let loaded: usize = self.loaded.values().sum();
        let streams = self.config.streamer.max_streams / 2;
        // The auditions' are none of the show's.
        let open = (self.streamer.open_streams()).saturating_sub(self.streamer.guest_streams());
        MAX_CART_LOADS
            .saturating_sub(loaded)
            .min(streams.saturating_sub(open))
    }

    /// The most cues a cart may load as auditions now.
    pub(super) fn audition_cart_room(&self) -> usize {
        MAX_AUDITIONS.saturating_sub(self.auditions.values().sum())
    }
}
