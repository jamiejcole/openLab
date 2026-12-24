// SPDX-License-Identifier: GPL-3.0-or-later

//! Edits that send a whole value (a cue's triggers, its fade and stop others or duck others, a
//! path, whose points go as one list, a Network cue's fade curve, a cue's levels and slices, its
//! effects and those of a patch's outputs, which each edit changes in place, the workspace's MIDI
//! controls, a cue list's timecode settings), held from when they are sent until the engine answers them. A later edit of the same value is built on the last one sent and not on
//! the stored value, or it would send the old value back and undo the first: a click that ends
//! typing makes two in one frame, and a slow engine can leave one unanswered over many frames.
//! An answer of any kind lets it go: done, refused, timed out or the connection lost; and a
//! window that closes takes its held edits with it. A refused edit is then not built on.

use std::borrow::Cow;

use openlab_core::{
    Command, Cue, CueId, CueKind, CueListId, CueProperty, CurveShape, FadePath, MidiControls,
    NetworkPath, OutputPatch, PatchProperty, TimecodeSync, WorkspaceSetting,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::window::Do;
use crate::client::Call;
use crate::effects;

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
            Do::Edit(command, _) | Do::Notes(command, ..) | Do::Settings(command) => Some(command),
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

    /// The patch as the edits sent and made leave its outputs' effects and pairs.
    pub fn patch<'p>(&self, out: &[Do], patch: &'p OutputPatch) -> Cow<'p, OutputPatch> {
        let mut sent = Cow::Borrowed(patch);
        for command in self.commands(out) {
            apply_patch(command, &mut sent);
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
        } => value.contains_key(PATH) || WHOLE.iter().any(|key| value.contains_key(*key)),
        Command::SetCueProperty { property, .. } => matches!(
            property,
            CueProperty::Triggers { .. }
                | CueProperty::FadeAndStopOthers { .. }
                | CueProperty::DuckOthers { .. }
                | CueProperty::Effects { .. }
                | CueProperty::EditEffects { .. }
        ),
        Command::SetWorkspaceSetting {
            setting: WorkspaceSetting::MidiControls { .. },
        } => true,
        Command::SetCueListTimecode { .. } => true,
        Command::SetPatchProperty { property, .. } => of_output_effects(property),
        Command::Transaction { commands } => commands.iter().any(whole),
        _ => false,
    }
}

fn of_output_effects(property: &PatchProperty) -> bool {
    matches!(
        property,
        PatchProperty::Effects { .. }
            | PatchProperty::EditEffects { .. }
            | PatchProperty::Channels { .. }
    )
}

fn apply_patch(command: &Command, patch: &mut Cow<'_, OutputPatch>) {
    match command {
        Command::SetPatchProperty { id, property }
            if *id == patch.id && of_output_effects(property) =>
        {
            effects::edit_patch(patch.to_mut(), property);
        }
        Command::Transaction { commands } => {
            for command in commands {
                apply_patch(command, patch);
            }
        }
        _ => {}
    }
}

/// The kind field a path is in, a Fade's or a Network cue's.
const PATH: &str = "path";
/// The kind field of a Network cue's 1D curve.
const CURVE: &str = "fade_curve";
/// The kind fields that go whole though each edit is of a part: a level typed, then a fader
/// dragged before the engine answers, must not take the typed one back.
const WHOLE: [&str; 4] = [CURVE, "levels", "patch_levels", "slices"];

/// The parts of a path the edit sets, and the cue; none for an edit of anything more.
fn path_parts(command: &Command) -> Option<(CueId, &Map<String, Value>)> {
    match command {
        Command::SetCueProperty {
            id,
            property: CueProperty::KindFields { value },
        } if value.len() == 1 => Some((*id, value.get(PATH)?.as_object()?)),
        _ => None,
    }
}

/// Whether `command` sets every value that `before` set, so that it need not be held too.
fn replaces(command: &Command, before: &Command) -> bool {
    if let (Command::Transaction { commands }, Command::Transaction { commands: old }) =
        (command, before)
    {
        return commands.len() == old.len()
            && commands
                .iter()
                .zip(old)
                .all(|(new, old)| replaces(new, old));
    }
    if let (Some((id, new)), Some((of, old))) = (path_parts(command), path_parts(before)) {
        return id == of && old.keys().all(|k| new.contains_key(k));
    }
    matches!((only_whole(command), only_whole(before)), (Some((id, new)), Some((of, old)))
        if id == of && old.keys().all(|k| new.contains_key(k)))
}

/// The cue and the fields of an edit that sets nothing but fields that go whole.
fn only_whole(command: &Command) -> Option<(CueId, &Map<String, Value>)> {
    match command {
        Command::SetCueProperty {
            id,
            property: CueProperty::KindFields { value },
        } if value.keys().all(|k| WHOLE.contains(&k.as_str())) => Some((*id, value)),
        _ => None,
    }
}

/// `value` with the parts sent; `None` for parts it cannot be read with.
fn with_parts<T: Serialize + DeserializeOwned>(value: &T, parts: &Map<String, Value>) -> Option<T> {
    let mut all = serde_json::to_value(value).ok()?;
    let fields = all.as_object_mut()?;
    fields.extend(parts.iter().map(|(k, v)| (k.clone(), v.clone())));
    serde_json::from_value(all).ok()
}

/// The kind with the path and the fields that go whole as the edit sets them.
fn apply_kind(value: &Map<String, Value>, cue: &mut Cow<'_, Cue>) {
    if let Some(parts) = value.get(PATH).and_then(Value::as_object) {
        match &cue.kind {
            CueKind::Fade { path, .. } => {
                if let Some(new) = with_parts::<FadePath>(path, parts)
                    && let CueKind::Fade { path, .. } = &mut cue.to_mut().kind
                {
                    **path = new;
                }
            }
            CueKind::Network { send, .. } => {
                if let Some(new) = with_parts::<NetworkPath>(&send.path, parts)
                    && let CueKind::Network { send, .. } = &mut cue.to_mut().kind
                {
                    send.path = new;
                }
            }
            _ => {}
        }
    }
    if let Some(curve) = value.get(CURVE)
        && let Ok(curve) = serde_json::from_value::<CurveShape>(curve.clone())
        && let CueKind::Network { send, .. } = &mut cue.to_mut().kind
    {
        send.fade_curve = curve;
    }
    let whole = value.iter().filter(|(k, _)| *k != CURVE);
    let whole: Map<_, _> = whole
        .filter(|(k, _)| WHOLE.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if !whole.is_empty()
        && let Some(kind) = with_parts(&cue.kind, &whole)
    {
        cue.to_mut().kind = kind;
    }
}

fn apply(command: &Command, cue: &mut Cow<'_, Cue>) {
    match command {
        Command::SetCueProperty { id, property } if *id == cue.id => match property {
            CueProperty::Triggers { value } => cue.to_mut().triggers = value.clone(),
            CueProperty::FadeAndStopOthers { value } => cue.to_mut().fade_and_stop_others = *value,
            CueProperty::DuckOthers { value } => cue.to_mut().duck_others = *value,
            CueProperty::Effects { list, value } => {
                effects::edit_kind(&mut cue.to_mut().kind, *list, Err(value));
            }
            CueProperty::EditEffects { list, edit } => {
                effects::edit_kind(&mut cue.to_mut().kind, *list, Ok(edit));
            }
            CueProperty::KindFields { value } => apply_kind(value, cue),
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
