// SPDX-License-Identifier: GPL-3.0-or-later

//! What a received message is about, looked up without a walk of the show: a stop among a flood
//! of messages is told from the starts as they arrive. Read from the workspace again at the first
//! message after an edit.

use std::collections::HashMap;

use openlab_core::{
    CueId, CueListId, MidiControls, MidiTrigger, VoiceMessage, Workspace, descendants,
};

use super::super::fire::Fired;
use super::super::model::DocModel;

#[derive(Clone, Copy, Debug)]
enum Triggered {
    List(CueListId),
    Cue(CueId),
}

/// Every cue by its number, with its list, in show order.
type Numbers = HashMap<String, Vec<(CueListId, CueId)>>;

/// Both parts with the edits of the workspace they were read at.
#[derive(Debug, Default)]
pub(in super::super) struct MidiIndex {
    /// Every MIDI trigger that is on, each list's before its cues', in show order.
    triggers: Option<(u64, Vec<(MidiTrigger, Triggered)>)>,
    numbers: Option<(u64, Numbers)>,
}

impl MidiIndex {
    /// The cues and lists `message` starts or lets go of.
    pub(super) fn fired_by(
        &mut self,
        model: &DocModel,
        message: &VoiceMessage,
        controls: &MidiControls,
    ) -> Fired {
        let edits = model.edits();
        let fresh = self.triggers.take().filter(|(at, _)| *at == edits);
        let (_, triggers) =
            (self.triggers).insert(fresh.unwrap_or_else(|| (edits, triggers(model.ws()))));
        let mut event = Fired::default();
        for (trigger, on) in triggers {
            if trigger.fires(message, controls.channel) {
                match on {
                    Triggered::List(list) => event.lists.push(*list),
                    Triggered::Cue(cue) => event.cues.push(*cue),
                }
            } else if trigger.released_by(message, controls.channel) {
                match on {
                    Triggered::List(list) if !controls.takes_key_of(message) => {
                        event.released_lists.push(*list);
                    }
                    Triggered::List(_) => {}
                    Triggered::Cue(cue) => event.released.push(*cue),
                }
            }
        }
        event
    }

    /// The first cue numbered `number`, in `list` or in any.
    pub(super) fn numbered(
        &mut self,
        model: &DocModel,
        number: &str,
        list: Option<CueListId>,
    ) -> Option<CueId> {
        let edits = model.edits();
        let fresh = self.numbers.take().filter(|(at, _)| *at == edits);
        let (_, numbers) =
            (self.numbers).insert(fresh.unwrap_or_else(|| (edits, numbers(model.ws()))));
        (numbers.get(number)?.iter())
            .find(|(within, _)| list.is_none_or(|list| list == *within))
            .map(|(_, cue)| *cue)
    }
}

fn triggers(ws: &Workspace) -> Vec<(MidiTrigger, Triggered)> {
    (ws.cue_lists.iter())
        .flat_map(|list| {
            let own = (list.settings.triggers.midi, Triggered::List(list.id));
            let cues = descendants(&list.cues).map(|c| (c.triggers.midi, Triggered::Cue(c.id)));
            std::iter::once(own).chain(cues)
        })
        .filter(|(trigger, _)| trigger.enabled)
        .collect()
}

fn numbers(ws: &Workspace) -> Numbers {
    let mut all: Numbers = HashMap::new();
    for list in &ws.cue_lists {
        for cue in descendants(&list.cues) {
            if let Some(number) = &cue.number {
                all.entry(number.clone())
                    .or_default()
                    .push((list.id, cue.id));
            }
        }
    }
    all
}
