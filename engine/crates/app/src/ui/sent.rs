// SPDX-License-Identifier: GPL-3.0-or-later

//! Edits that send a whole value (a cue's triggers, its fade and stop others or duck others, the
//! workspace's MIDI controls, a region's edge blend, a cue list's timecode settings), held from when they are sent until the
//! engine answers them. A later edit of the same value is built on the last one sent and not on
//! the stored value, or it would send the old value back and undo the first: a click that ends
//! typing makes two in one frame, and a slow engine can leave one unanswered over many frames.
//! An answer of any kind lets it go: done, refused, timed out or the connection lost; and a
//! window that closes takes its held edits with it. A refused edit is then not built on.

use std::borrow::Cow;

use openlab_core::{
    Command, Cue, CueListId, CueProperty, EdgeBlend, MidiControls, RegionId, RegionProperty,
    StageId, TimecodeSync, WorkspaceSetting,
};

use super::window::Do;
use crate::client::Call;

/// A window's whole-value edits not answered yet, oldest first. Each call is held here alone, so
/// no one else takes its answer.
#[derive(Debug, Default)]
pub struct Sent(Vec<(Command, Call)>);

impl Sent {
    /// Holds `command` until `call` is answered, if it sends a whole value.
    pub fn hold(&mut self, command: Command, call: Call) {
        self.0.retain(|(_, call)| !call.is_answered());
        if whole(&command) && !call.is_answered() {
            self.0.push((command, call));
        }
    }

    /// Lets go of every held edit: an undo or redo is sent after them, so an edit made next must
    /// not bring an undone value back.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// How many are held.
    pub fn len(&self) -> usize {
        self.0
            .iter()
            .filter(|(_, call)| !call.is_answered())
            .count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The held edits, then those made this frame and not sent yet, in the order made.
    fn commands<'a>(&'a self, out: &'a [Do]) -> impl Iterator<Item = &'a Command> {
        let held = self
            .0
            .iter()
            .filter(|(_, call)| !call.is_answered())
            .map(|(command, _)| command);
        let made = out.iter().filter_map(|one| match one {
            Do::Edit(command, _) | Do::Settings(command) => Some(command),
            _ => None,
        });
        held.chain(made)
    }

    /// The cue as the edits sent and made leave its whole values.
    pub fn cue<'c>(&self, out: &[Do], cue: &'c Cue) -> Cow<'c, Cue> {
        let mut sent = Cow::Borrowed(cue);
        for command in self.commands(out) {
            apply(command, &mut sent);
        }
        sent
    }

    /// The workspace's MIDI controls as the last edit sent or made leaves them, if there is one.
    pub fn midi_controls<'a>(&'a self, out: &'a [Do]) -> Option<&'a MidiControls> {
        self.commands(out)
            .filter_map(|command| match command {
                Command::SetWorkspaceSetting {
                    setting: WorkspaceSetting::MidiControls { value },
                } => Some(value.as_ref()),
                _ => None,
            })
            .last()
    }

    /// The region's edge blend as the last edit sent or made leaves it, if there is one.
    pub fn blend(&self, out: &[Do], stage: StageId, region: RegionId) -> Option<EdgeBlend> {
        self.commands(out)
            .filter_map(|command| match command {
                Command::SetRegionProperty {
                    stage: s,
                    id,
                    property: RegionProperty::Blend { value },
                } if *s == stage && *id == region => Some(*value),
                _ => None,
            })
            .last()
    }
}

impl Sent {
    /// The list's timecode settings as the last edit sent or made leaves them, if there is one.
    pub fn list_timecode<'a>(&'a self, out: &'a [Do], list: CueListId) -> Option<&'a TimecodeSync> {
        self.commands(out)
            .filter_map(|command| match command {
                Command::SetCueListTimecode { id, timecode } if *id == list => Some(timecode),
                _ => None,
            })
            .last()
    }
}

/// Whether the edit sends a whole value, alone or in a transaction.
pub fn whole(command: &Command) -> bool {
    match command {
        Command::SetCueProperty { property, .. } => matches!(
            property,
            CueProperty::Triggers { .. }
                | CueProperty::FadeAndStopOthers { .. }
                | CueProperty::DuckOthers { .. }
        ),
        Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::MidiControls { .. },
        } => true,
        Command::SetRegionProperty {
            property: RegionProperty::Blend { .. },
            ..
        } => true,
        Command::SetCueListTimecode { .. } => true,
        Command::Transaction { commands } => commands.iter().any(whole),
        _ => false,
    }
}

fn apply(command: &Command, cue: &mut Cow<'_, Cue>) {
    match command {
        Command::SetCueProperty { id, property } if *id == cue.id => match property {
            CueProperty::Triggers { value } => cue.to_mut().triggers = value.clone(),
            CueProperty::FadeAndStopOthers { value } => cue.to_mut().fade_and_stop_others = *value,
            CueProperty::DuckOthers { value } => cue.to_mut().duck_others = *value,
            _ => {}
        },
        Command::Transaction { commands } => {
            for command in commands {
                apply(command, cue);
            }
        }
        _ => {}
    }
}
