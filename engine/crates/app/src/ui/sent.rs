// SPDX-License-Identifier: GPL-3.0-or-later

//! Edits that send a whole value (a cue's triggers, its fade and stop others or duck others, a
//! Fade's path, whose points go as one list, the workspace's MIDI controls, a cue list's timecode
//! settings), held from when they are sent until the
//! engine answers them. A later edit of the same value is built on the last one sent and not on
//! the stored value, or it would send the old value back and undo the first: a click that ends
//! typing makes two in one frame, and a slow engine can leave one unanswered over many frames.
//! An answer of any kind lets it go: done, refused, timed out or the connection lost; and a
//! window that closes takes its held edits with it. A refused edit is then not built on.

use std::borrow::Cow;

use openlab_core::{
    Command, Cue, CueId, CueKind, CueListId, CueProperty, FadePath, MidiControls, TimecodeSync,
    WorkspaceSetting,
};
use serde_json::{Map, Value};

use super::window::Do;
use crate::client::Call;

/// A window's whole-value edits not answered yet, oldest first. Each call is held here alone, so
/// no one else takes its answer.
#[derive(Debug, Default)]
pub struct Sent(Vec<(Command, Call)>);

impl Sent {
    /// Holds `command` until `call` is answered, if it sends a whole value.
    pub fn hold(&mut self, command: Command, call: Call) {
        // An edit of the same parts of a path stands in for the one before it, so a drag of many
        // points on a slow engine holds one list and not one a frame.
        self.0
            .retain(|(before, call)| !call.is_answered() && !replaces(&command, before));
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
        Command::SetCueProperty {
            property: CueProperty::KindFields { value },
            ..
        } => value.contains_key(PATH),
        Command::SetCueProperty { property, .. } => matches!(
            property,
            CueProperty::Triggers { .. }
                | CueProperty::FadeAndStopOthers { .. }
                | CueProperty::DuckOthers { .. }
        ),
        Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::MidiControls { .. },
        } => true,
        Command::SetCueListTimecode { .. } => true,
        Command::Transaction { commands } => commands.iter().any(whole),
        _ => false,
    }
}

/// The kind field a Fade's path is in.
const PATH: &str = "path";

/// The parts of a Fade's path the edit sets, and the Fade; none for an edit of anything more.
fn path_parts(command: &Command) -> Option<(CueId, &Map<String, Value>)> {
    match command {
        Command::SetCueProperty {
            id,
            property: CueProperty::KindFields { value },
        } if value.len() == 1 => Some((*id, value.get(PATH)?.as_object()?)),
        _ => None,
    }
}

/// Whether `command` sets every part of a path that `before` set.
fn replaces(command: &Command, before: &Command) -> bool {
    match (path_parts(command), path_parts(before)) {
        (Some((id, new)), Some((of, old))) => id == of && old.keys().all(|k| new.contains_key(k)),
        _ => false,
    }
}

/// `path` with the parts sent; as it was for parts it cannot be read with.
fn with_parts(path: &FadePath, parts: &Map<String, Value>) -> Option<FadePath> {
    let mut all = serde_json::to_value(path).ok()?;
    let fields = all.as_object_mut()?;
    fields.extend(parts.iter().map(|(k, v)| (k.clone(), v.clone())));
    serde_json::from_value(all).ok()
}

fn apply(command: &Command, cue: &mut Cow<'_, Cue>) {
    match command {
        Command::SetCueProperty { id, property } if *id == cue.id => match property {
            CueProperty::Triggers { value } => cue.to_mut().triggers = value.clone(),
            CueProperty::FadeAndStopOthers { value } => cue.to_mut().fade_and_stop_others = *value,
            CueProperty::DuckOthers { value } => cue.to_mut().duck_others = *value,
            CueProperty::KindFields { value } => {
                if let Some(parts) = value.get(PATH).and_then(Value::as_object)
                    && let CueKind::Fade { path, .. } = &cue.kind
                    && let Some(new) = with_parts(path, parts)
                    && let CueKind::Fade { path, .. } = &mut cue.to_mut().kind
                {
                    **path = new;
                }
            }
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
