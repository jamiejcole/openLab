// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue property commands (`SetCueProperty`, `BatchSet`; ED-04): reading, checking and
//! writing one [`CueProperty`] of a cue. Same rules as every command (see `command.rs`).

use crate::cue::{
    ContinueMode, Cue, CueColor, CueKind, MAX_TIME, OscArg, PatchFadeLevels, SecondTrigger,
    TargetType, Triggers,
};
use crate::effects::{EffectIssue, Medium};
use crate::model::{CueId, Workspace};
use crate::network::MessageIssue;
use crate::picture::BlendMode;
use crate::playback_rate::{FadeRate, hold_rate};
use crate::tree::{CuePath, cue_at, cue_at_mut, find_path, find_paths};
use crate::validate::{
    IssueKind, MAX_NETWORK_ADDRESS_BYTES, MAX_NETWORK_ARGS, MAX_NETWORK_STRING_BYTES, Severity,
    ValidationIssue, subtree_issues,
};

use super::{Command, CommandError, CueProperty, Inverse, edited_effects, no_change, refuse};

// ---------------------------------------------------------------------------------------------
// Properties

impl CueProperty {
    /// The same property with the value `cue` has now, or `None` if `cue` cannot have it.
    fn current(&self, cue: &Cue) -> Option<Self> {
        Some(match self {
            Self::Name { .. } => Self::Name {
                value: cue.name.clone(),
            },
            Self::Notes { .. } => Self::Notes {
                value: cue.notes.clone(),
                runs: cue.notes_runs.clone(),
            },
            Self::Color { .. } => Self::Color { value: cue.color },
            Self::SecondColor { .. } => Self::SecondColor {
                value: cue.second_color,
            },
            Self::Flagged { .. } => Self::Flagged { value: cue.flagged },
            Self::Armed { .. } => Self::Armed { value: cue.armed },
            Self::AutoLoad { .. } => Self::AutoLoad {
                value: cue.auto_load,
            },
            Self::SkipIfDisarmed { .. } => Self::SkipIfDisarmed {
                value: cue.skip_if_disarmed,
            },
            Self::PreWait { .. } => Self::PreWait {
                value: cue.pre_wait,
            },
            Self::PostWait { .. } => Self::PostWait {
                value: cue.effective_post_wait(),
            },
            Self::ContinueMode { .. } => Self::ContinueMode {
                value: cue.continue_mode,
            },
            Self::Triggers { .. } => Self::Triggers {
                value: cue.triggers.clone(),
            },
            Self::SecondTrigger { .. } => Self::SecondTrigger {
                value: cue.second_trigger,
            },
            Self::SecondTriggerOnRelease { .. } => Self::SecondTriggerOnRelease {
                value: cue.second_trigger_on_release,
            },
            Self::FadeAndStopOthers { .. } => Self::FadeAndStopOthers {
                value: cue.fade_and_stop_others,
            },
            Self::DuckOthers { .. } => Self::DuckOthers {
                value: cue.duck_others,
            },
            Self::Target { .. } => {
                if !cue.kind.has_target() {
                    return None;
                }
                Self::Target {
                    value: cue.kind.target(),
                }
            }
            Self::GroupMode { .. } => match &cue.kind {
                CueKind::Group { mode, .. } => Self::GroupMode { value: *mode },
                _ => return None,
            },
            Self::Crossfade { .. } => match &cue.kind {
                CueKind::Group { crossfade, .. } => Self::Crossfade {
                    value: (**crossfade).clone(),
                },
                _ => return None,
            },
            Self::Kind { .. } | Self::KindFields { .. } => Self::Kind {
                value: cue.kind.clone(),
            },
            Self::Media { .. } => match &cue.kind {
                CueKind::Audio { media, .. } | CueKind::Video { media, .. } => Self::Media {
                    value: media.clone(),
                },
                _ => return None,
            },
            Self::Stage { .. } => match &cue.kind {
                CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => {
                    Self::Stage { value: *stage }
                }
                _ => return None,
            },
            Self::Effects { list, .. } | Self::EditEffects { list, .. } => Self::Effects {
                list: *list,
                value: cue.kind.effects_in(*list)?.clone(),
            },
            Self::BlendMode { .. } => Self::BlendMode {
                value: cue.kind.picture_look()?.blend_mode,
            },
            Self::Destination { .. } => match &cue.kind {
                CueKind::Network { destination, .. } => Self::Destination {
                    value: *destination,
                },
                _ => return None,
            },
            Self::Address { .. } => match &cue.kind {
                CueKind::Network { address, .. } => Self::Address {
                    value: address.clone(),
                },
                _ => return None,
            },
            Self::Args { .. } => match &cue.kind {
                CueKind::Network { args, .. } => Self::Args {
                    value: args.clone(),
                },
                _ => return None,
            },
            Self::Duration { .. } => match &cue.kind {
                CueKind::Wait { duration }
                | CueKind::Fade { duration, .. }
                | CueKind::Mic { duration, .. } => Self::Duration { value: *duration },
                CueKind::Network { send, .. } => Self::Duration {
                    value: send.duration,
                },
                CueKind::Midi { message, .. } => Self::Duration {
                    value: message.duration,
                },
                // Its duration is held as its end frame: the whole kind puts that back exactly.
                CueKind::Timecode { .. } => Self::Kind {
                    value: cue.kind.clone(),
                },
                _ => return None,
            },
            Self::LoadToTime { .. } => match &cue.kind {
                CueKind::Load { load_to_time, .. } => Self::LoadToTime {
                    value: *load_to_time,
                },
                _ => return None,
            },
        })
    }

    /// Whether `other` sets the same field (`History` coalescing).
    pub(crate) fn same_slot(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            && self.effect_list() == other.effect_list()
    }

    /// Which list of effects it sets, if it sets one: a different list is a different value.
    pub(crate) fn effect_list(&self) -> Option<Medium> {
        match self {
            Self::Effects { list, .. } | Self::EditEffects { list, .. } => Some(*list),
            _ => None,
        }
    }

    /// Sets the property. Returns `false`, changing nothing, if `cue` cannot have it.
    fn write(&self, cue: &mut Cue) -> bool {
        match self {
            Self::Name { value } => cue.name.clone_from(value),
            Self::Notes { value, runs } => {
                cue.notes.clone_from(value);
                cue.notes_runs.clone_from(runs);
            }
            Self::Color { value } => cue.color = *value,
            Self::SecondColor { value } => cue.second_color = *value,
            Self::Flagged { value } => cue.flagged = *value,
            Self::Armed { value } => cue.armed = *value,
            Self::AutoLoad { value } => cue.auto_load = *value,
            Self::SkipIfDisarmed { value } => cue.skip_if_disarmed = *value,
            Self::PreWait { value } => cue.pre_wait = *value,
            // A Wait cue's post-wait is its duration (QLab 5): setting it sets the duration.
            Self::PostWait { value } => match &mut cue.kind {
                CueKind::Wait { duration } => *duration = *value,
                _ => cue.post_wait = *value,
            },
            Self::ContinueMode { value } => cue.continue_mode = *value,
            Self::Triggers { value } => cue.triggers.clone_from(value),
            Self::SecondTrigger { value } => cue.second_trigger = *value,
            Self::SecondTriggerOnRelease { value } => cue.second_trigger_on_release = *value,
            Self::FadeAndStopOthers { value } => cue.fade_and_stop_others = *value,
            Self::DuckOthers { value } => cue.duck_others = *value,
            Self::Target { value } => return cue.kind.set_target(*value),
            Self::GroupMode { value } => match &mut cue.kind {
                CueKind::Group { mode, .. } => *mode = *value,
                _ => return false,
            },
            Self::Crossfade { value } => match &mut cue.kind {
                CueKind::Group { crossfade, .. } => (**crossfade).clone_from(value),
                _ => return false,
            },
            Self::Kind { value } => cue.kind = value.clone(),
            // Resolved to a `Kind` by `set_property` before anything is written.
            Self::KindFields { .. } => return false,
            Self::Media { value } => match &mut cue.kind {
                CueKind::Audio { media, .. } | CueKind::Video { media, .. } => {
                    media.clone_from(value);
                }
                _ => return false,
            },
            Self::Stage { value } => match &mut cue.kind {
                CueKind::Video { stage, .. } | CueKind::Text { stage, .. } => *stage = *value,
                _ => return false,
            },
            Self::Effects { list, value } => {
                let effects = match list {
                    Medium::Sound => cue.kind.effects_mut(),
                    Medium::Picture => cue.kind.picture_effects_mut(),
                };
                match effects {
                    Some(effects) => effects.clone_from(value),
                    None => return false,
                }
            }
            Self::BlendMode { value } => match &mut cue.kind {
                CueKind::Video { picture, .. } | CueKind::Text { picture, .. } => {
                    picture.blend_mode = *value;
                }
                _ => return false,
            },
            // Resolved to an `Effects` by `set_property` before anything is written.
            Self::EditEffects { .. } => return false,
            Self::Destination { value } => match &mut cue.kind {
                CueKind::Network { destination, .. } => *destination = *value,
                _ => return false,
            },
            Self::Address { value } => match &mut cue.kind {
                CueKind::Network { address, .. } => address.clone_from(value),
                _ => return false,
            },
            Self::Args { value } => match &mut cue.kind {
                CueKind::Network { args, .. } => args.clone_from(value),
                _ => return false,
            },
            Self::Duration { value } => match &mut cue.kind {
                // A Mic cue's 0 runs until it is stopped (QLab 5 manual p. 186).
                CueKind::Wait { duration }
                | CueKind::Fade { duration, .. }
                | CueKind::Mic { duration, .. } => *duration = *value,
                // No fade with a duration is the resend (QLab 5 manual p. 366): nothing else
                // changes.
                CueKind::Network { send, .. } => send.duration = *value,
                CueKind::Midi { message, .. } => message.duration = *value,
                // The end moves to the frame that far after the start (QLab 5 manual p. 379).
                CueKind::Timecode {
                    rate,
                    start_frame,
                    end_frame,
                    ..
                } => match rate.end_for(*start_frame, *value) {
                    // No duration: it runs until stopped (QLab 5 manual p. 379).
                    Some(end) if end == *start_frame => *end_frame = None,
                    Some(end) => *end_frame = Some(end),
                    None => return false,
                },
                _ => return false,
            },
            Self::LoadToTime { value } => match &mut cue.kind {
                CueKind::Load { load_to_time, .. } => *load_to_time = *value,
                _ => return false,
            },
        }
        true
    }
}

/// The size [`IssueKind::TooLarge`] bounds for `field` of the one cue in `cue` (bytes; entries
/// for `args`; the longest string argument for `args.value`).
fn sized(cue: &[Cue; 1], field: &str) -> usize {
    let [cue] = cue;
    let (address, args) = match &cue.kind {
        CueKind::Network { address, args, .. } => (address.len(), args.as_slice()),
        _ => (0, &[][..]),
    };
    match field {
        "name" => cue.name.len(),
        "notes" => cue.notes.len(),
        "address" => address,
        "args" => args.len(),
        "args.value" => args
            .iter()
            .map(|a| match a {
                OscArg::String { value } => value.len(),
                _ => 0,
            })
            .max()
            .unwrap_or(0),
        _ => 0,
    }
}

/// As [`sized`], for the effects past a size limit.
fn effects_oversize([cue]: &[Cue; 1]) -> usize {
    [cue.kind.effects(), cue.kind.picture_effects()]
        .into_iter()
        .flatten()
        .fold(0, |sum: usize, e| sum.saturating_add(e.oversize()))
}

/// A cue with every field valid, to check one new value on its own.
pub(crate) fn blank_cue(id: CueId) -> Cue {
    Cue {
        id,
        number: None,
        name: String::new(),
        notes: String::new(),
        notes_runs: Vec::new(),
        color: CueColor::None,
        second_color: CueColor::None,
        flagged: false,
        armed: true,
        auto_load: false,
        skip_if_disarmed: false,
        pre_wait: 0.0,
        post_wait: 0.0,
        continue_mode: ContinueMode::DoNotContinue,
        triggers: Triggers {
            hotkey: None,
            hotkey_enabled: false,
            wall_clock: Default::default(),
            midi: Default::default(),
            timecode: Default::default(),
        },
        second_trigger: SecondTrigger::Nothing,
        second_trigger_on_release: false,
        fade_and_stop_others: crate::cue::FadeAndStopOthers::default(),
        duck_others: crate::cue::DuckOthers::default(),
        cart_position: None,
        kind: CueKind::Memo,
    }
}

/// Kind fields whose value is an object a `KindFields` edit may give only some parts of, so that
/// two edits of different parts sent before either is answered both hold.
pub const PARTIAL_KIND_FIELDS: [&str; 7] = [
    "translation",
    "scale",
    "anchor",
    "crop",
    "geometry",
    "path",
    "rate",
];

/// Kind fields, by kind, a file leaves out at their default (so they are missing from the kind
/// as it is now) that a `KindFields` edit may still name.
const OMITTED_FIELDS: [(&str, &str); 17] = [
    ("audio", "effects"),
    ("mic", "effects"),
    ("video", "effects"),
    ("fade", "effects"),
    ("fade", "rate"),
    ("fade", "target_type"),
    ("fade", "target_patch"),
    ("fade", "patch_levels"),
    ("reset", "target_type"),
    ("reset", "target_patch"),
    ("text", "runs"),
    ("network", "text"),
    // Pictures' blend modes and effects (VID-10).
    ("video", "picture_effects"),
    ("video", "blend_mode"),
    ("text", "picture_effects"),
    ("text", "blend_mode"),
    ("fade", "picture_effects"),
];

/// What a kind field a file leaves out at its default stands for, for a kind of `kind_type`
/// (its `type` tag): the value the kind is read with when the field is absent. `None` when the
/// field is not one left out.
pub fn omitted_kind_field(kind_type: &str, key: &str) -> Option<serde_json::Value> {
    use serde_json::Value;
    OMITTED_FIELDS
        .contains(&(kind_type, key))
        .then(|| match key {
            "rate" => serde_json::to_value(FadeRate::default()).unwrap_or_default(),
            "target_type" => serde_json::to_value(TargetType::default()).unwrap_or_default(),
            "patch_levels" => serde_json::to_value(PatchFadeLevels::default()).unwrap_or_default(),
            "text" => Value::String(String::new()),
            "runs" | "effects" | "picture_effects" => Value::Array(Vec::new()),
            "blend_mode" => serde_json::to_value(BlendMode::default()).unwrap_or_default(),
            _ => Value::Null,
        })
}

/// The cue's kind with `fields` set, every other field as it is now.
fn merge_kind_fields(
    id: CueId,
    kind: &CueKind,
    fields: &serde_json::Map<String, serde_json::Value>,
) -> Result<CueKind, CommandError> {
    let Ok(serde_json::Value::Object(mut merged)) = serde_json::to_value(kind) else {
        return Err(CommandError::Internal);
    };
    for (key, value) in fields {
        if matches!(key.as_str(), "type" | "children" | "media") {
            return Err(CommandError::InvalidValue(
                "that kind field cannot be set on its own",
            ));
        }
        let kind_type = merged
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or_default();
        if !merged.contains_key(key)
            && let Some(unset) = omitted_kind_field(kind_type, key)
        {
            merged.insert(key.clone(), unset);
        }
        let Some(slot) = merged.get_mut(key) else {
            return Err(CommandError::PropertyNotApplicable(id));
        };
        // A Video cue's pair or crop, or a Fade cue's picture values (a pair in them too), may
        // name only the parts that change, so two edits of different parts sent before either is
        // answered (an OSC peer's cropTop then cropLeft) both hold.
        if PARTIAL_KIND_FIELDS.contains(&key.as_str())
            && let (serde_json::Value::Object(now), serde_json::Value::Object(parts)) =
                (&mut *slot, value)
        {
            merge_parts(now, parts)?;
            continue;
        }
        *slot = value.clone();
    }
    // A Text cue's new words without their styled parts are plain: runs counted in the old words
    // would style the wrong characters (an OSC peer's or another client's text alone).
    if let CueKind::Text { style, .. } = kind
        && !fields.contains_key("runs")
        && fields
            .get("text")
            .is_some_and(|t| t.as_str() != Some(style.text.as_str()))
    {
        merged.remove("runs");
    }
    let mut merged_kind = serde_json::from_value(serde_json::Value::Object(merged))
        .map_err(|_| CommandError::InvalidValue("a kind field has a value of the wrong type"))?;
    if fields.contains_key("rate") {
        match &mut merged_kind {
            CueKind::Audio { rate, .. } => hold_rate(rate),
            CueKind::Video { timing, .. } => hold_rate(&mut timing.rate),
            CueKind::Fade { rate, .. } => hold_rate(&mut rate.to),
            _ => {}
        }
    }
    // A Network cue's curve is drawn in the values its fade runs between: a new one of them
    // without a curve of its own leaves a line with no points (QLab 5, seen 2026-12-23).
    if let (CueKind::Network { send: was, .. }, CueKind::Network { send, .. }) =
        (kind, &mut merged_kind)
        && !fields.contains_key("fade_curve")
        && (send.fade_from, send.fade_to) != (was.fade_from, was.fade_to)
    {
        send.fade_curve.points.clear();
    }
    Ok(merged_kind)
}

/// Sets each of `parts` in `now`, an object part by its own parts; a part `now` lacks is refused.
fn merge_parts(
    now: &mut serde_json::Map<String, serde_json::Value>,
    parts: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), CommandError> {
    for (part, v) in parts {
        let Some(old) = now.get_mut(part) else {
            return Err(CommandError::InvalidValue("a kind field has no such part"));
        };
        match (old, v) {
            (serde_json::Value::Object(old), serde_json::Value::Object(inner)) => {
                merge_parts(old, inner)?;
            }
            (old, v) => *old = v.clone(),
        }
    }
    Ok(())
}

pub(super) fn set_property(
    ws: &mut Workspace,
    id: CueId,
    property: CueProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let path = find_path(ws, id).ok_or(CommandError::CueNotFound(id))?;
    set_property_at(ws, &path, id, property, restoring)
}

/// [`set_property`] of the cue `id`, which is at `path`. It stays there.
pub(super) fn set_property_at(
    ws: &mut Workspace,
    path: &CuePath,
    id: CueId,
    property: CueProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let cue = cue_at(ws, path).ok_or(CommandError::Internal)?;
    // A cart's cues never continue (QLab 5 manual p. 136).
    if matches!(&property, CueProperty::ContinueMode { value } if *value != ContinueMode::DoNotContinue)
        && super::cart::on_cart(ws, path)
    {
        return Err(CommandError::ContinueInCart(id));
    }
    // Judged and applied as the whole new kind, against the kind the cue has now.
    let property = match property {
        CueProperty::KindFields { value } => {
            if matches!(cue.kind, CueKind::Group { .. }) {
                return Err(CommandError::KindChangeInvolvesGroup(id));
            }
            CueProperty::Kind {
                value: merge_kind_fields(id, &cue.kind, &value)?,
            }
        }
        CueProperty::EditEffects { list, edit } => CueProperty::Effects {
            list,
            value: edited_effects(
                cue.kind
                    .effects_in(list)
                    .ok_or(CommandError::PropertyNotApplicable(id))?,
                &edit,
            )?,
        },
        other => other,
    };
    // A level beyond the workspace limits is put at them, as QLab does for every way a level is
    // set; an undo or redo puts back a value that was within them.
    let mut property = property;
    // A Timecode cue's new rate keeps the labels its start and end read, where this edit did
    // not set them itself.
    if !restoring
        && let CueKind::Timecode {
            rate: was,
            start_frame: old_start,
            end_frame: old_end,
            ..
        } = cue.kind
        && let CueProperty::Kind {
            value:
                CueKind::Timecode {
                    rate,
                    start_frame,
                    end_frame,
                    ..
                },
        } = &mut property
        && *rate != was
    {
        if *start_frame == old_start {
            *start_frame = was.relabel(*rate, old_start);
        }
        if *end_frame == old_end {
            *end_frame = old_end.map(|e| was.relabel(*rate, e));
        }
    }
    if !restoring && let CueProperty::Kind { value } = &mut property {
        ws.clamp_kind(value);
    }
    if let CueProperty::Kind { value } = &property
        && (matches!(cue.kind, CueKind::Group { .. }) || matches!(value, CueKind::Group { .. }))
    {
        return Err(CommandError::KindChangeInvolvesGroup(id));
    }
    if let (CueProperty::Duration { value }, CueKind::Timecode { .. }) = (&property, &cue.kind)
        && (!value.is_finite() || *value < 0.0 || *value > MAX_TIME)
    {
        return Err(CommandError::InvalidValue(
            "a duration is a finite time from 0 to 24 hours",
        ));
    }
    let old = property
        .current(cue)
        .ok_or(CommandError::PropertyNotApplicable(id))?;
    // Judged by itself: a probe of a group would copy and judge everything in it.
    if let CueProperty::Crossfade { value } = &property {
        let issues = (value.clone().repair().into_iter())
            .map(|field| ValidationIssue {
                severity: Severity::Warning,
                cue_id: Some(id),
                kind: IssueKind::InvalidValue { field },
            })
            .collect();
        refuse(issues)?;
    }

    // The new value has to be valid by itself. Judging it inside the cue would excuse a bad
    // value whenever the cue already had a problem in the same field.
    // A value inside the kind is judged in a copy of the cue's kind, so the probe has the field.
    let in_kind = matches!(
        property,
        CueProperty::Duration { .. }
            | CueProperty::LoadToTime { .. }
            | CueProperty::Effects { .. }
            | CueProperty::BlendMode { .. }
    );
    let blank = || {
        let mut c = blank_cue(id);
        if in_kind {
            c.kind = cue.kind.clone();
        }
        c
    };
    let mut probe = blank();
    if in_kind
        || matches!(
            property,
            CueProperty::Kind { .. }
                | CueProperty::Name { .. }
                | CueProperty::Notes { .. }
                | CueProperty::PreWait { .. }
                | CueProperty::PostWait { .. }
                | CueProperty::Triggers { .. }
                | CueProperty::FadeAndStopOthers { .. }
                | CueProperty::DuckOthers { .. }
        )
    {
        property.write(&mut probe);
        if !restoring {
            // Only what the new value introduces: the old one may carry a warning from load.
            let mut was = blank();
            old.write(&mut was);
            let was = [was];
            let probe = [probe];
            let existing = subtree_issues(ws, &was, path.indices.len());
            let issues = subtree_issues(ws, &probe, path.indices.len())
                .into_iter()
                .filter(|i| match i.kind {
                    // A loaded over-limit value may be replaced by one no longer than it.
                    IssueKind::TooLarge { field, .. } if existing.contains(i) => {
                        sized(&probe, field) > sized(&was, field)
                    }
                    IssueKind::Effect {
                        issue: EffectIssue::TooLarge { .. },
                        ..
                    } if existing.contains(i) => effects_oversize(&probe) > effects_oversize(&was),
                    _ => !existing.contains(i),
                })
                .collect();
            refuse(issues)?;
        }
    }

    if old == property {
        return Ok(no_change());
    }
    if !restoring {
        check_network_value(cue, &property)?;
    }
    let cue = cue_at_mut(ws, path).ok_or(CommandError::Internal)?;
    if !property.write(cue) {
        return Err(CommandError::Internal);
    }
    Ok(Command::SetCueProperty { id, property: old })
}

/// A new Network address or argument list is accepted whatever it says (a destination that
/// names no patch, or none, too: the cue shows broken, `network_patch_missing`); only the
/// memory bounds ([`MAX_NETWORK_ADDRESS_BYTES`] and the others) are refused, as for a new or
/// replaced Network cue (`subtree_issues`). A non-finite float is also refused: JSON cannot hold
/// one, so the show would not save and load back (load repairs it to 0 with a warning).
fn check_network_value(cue: &Cue, property: &CueProperty) -> Result<(), CommandError> {
    if !matches!(cue.kind, CueKind::Network { .. }) {
        return Ok(());
    }
    let issue = match property {
        CueProperty::Address { value } if value.len() > MAX_NETWORK_ADDRESS_BYTES => {
            MessageIssue::AddressTooLong
        }
        CueProperty::Args { value } if value.len() > MAX_NETWORK_ARGS => MessageIssue::TooManyArgs,
        CueProperty::Args { value } if value.iter().any(OscArg::is_damaged) => {
            MessageIssue::FloatNotFinite
        }
        CueProperty::Args { value }
            if value.iter().any(
                |a| matches!(a, OscArg::String { value } if value.len() > MAX_NETWORK_STRING_BYTES),
            ) =>
        {
            MessageIssue::StringTooLong
        }
        _ => return Ok(()),
    };
    Err(CommandError::InvalidMessage(issue))
}

/// `BatchSet`: applies the property in place, one cue at a time, keeping each cue's old value.
/// If a cue is refused, the cues already written get their old values back (in reverse, so a
/// repeated id also ends as it began). The cost follows the cues touched, not the show; the
/// workspace is not cloned. The inverse is the same flat list of `SetCueProperty` a
/// `Transaction` of the sets would give.
pub(super) fn batch_set(
    ws: &mut Workspace,
    ids: Vec<CueId>,
    property: &CueProperty,
    restoring: bool,
) -> Result<Inverse, CommandError> {
    let mut undo_steps: Vec<Inverse> = Vec::with_capacity(ids.len());
    let paths = find_paths(ws, ids.iter().copied());
    for (index, id) in ids.into_iter().enumerate() {
        let path = paths.get(&id).ok_or(CommandError::CueNotFound(id));
        match path.and_then(|path| set_property_at(ws, path, id, property.clone(), restoring)) {
            Ok(inverse) => undo_steps.push(inverse),
            Err(error) => {
                // Each inverse is a plain write of a value the cue held, so it cannot be
                // refused; `restoring` skips validation for the same reason.
                while let Some(step) = undo_steps.pop() {
                    if let Command::SetCueProperty { id, property } = step {
                        let _ = set_property(ws, id, property, true);
                    }
                }
                return Err(CommandError::InTransaction {
                    index,
                    source: Box::new(error),
                });
            }
        }
    }
    undo_steps.reverse();
    Ok(Command::Transaction {
        commands: undo_steps
            .into_iter()
            .flat_map(|step| match step {
                Command::Transaction { commands } => commands,
                other => vec![other],
            })
            .collect(),
    })
}
