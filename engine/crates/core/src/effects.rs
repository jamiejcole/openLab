// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects as the show holds them: the chain of sound (AUD-16) of an Audio, Mic or Video cue, the
//! chain of a picture (VID-10) of a Video or Text cue, the effects a Fade cue moves, and the
//! chain of a patch's output. A list holds effects of one [`Medium`].
//!
//! An effect's id is its own within its chain, not in the workspace. So copying a cue keeps its
//! effects' ids: a Fade cue names its target's effects by them, and finds them whether it still
//! aims at the original or, copied with it, at the copy.
//!
//! An effect this version does not have (another `kind`, or `plugin`) is held as it was read and
//! written back whole, so a show passes through an older openLab, or a computer without the
//! plug-in, unharmed. Reading is lenient: any JSON value in `effects` opens, and
//! [`Effects::repair`] says what was wrong with it.

mod catalogue;

use std::collections::HashSet;
use std::fmt;
use std::ops::Deref;
use std::sync::Arc;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use uuid::Uuid;

pub use catalogue::{
    EffectCatalogue, EffectKind, EffectSpec, Medium, ParamRange, ParamSpec, ParamValue, Unit,
};

use crate::model::EffectId;
use crate::weight::json_len;

/// Most effects of one cue.
pub const MAX_CUE_EFFECTS: usize = 8;
/// Most effects of one cue output or device output of a patch.
pub const MAX_OUTPUT_EFFECTS: usize = 4;
/// The `kind` of a hosted plug-in: `params` holds its `format`, `identifier`, `name` and
/// `state` (text).
pub const PLUGIN_KIND: &str = "plugin";
/// Longest `state` of a plug-in, bytes. A cue goes to every client whole on each edit of it, and
/// must fit in one client frame.
pub const MAX_PLUGIN_STATE_BYTES: usize = 256 * 1024;
/// Longest effect openLab does not have, as compact JSON, bytes.
pub const MAX_KEPT_EFFECT_BYTES: usize = MAX_PLUGIN_STATE_BYTES + 16 * 1024;
/// Deepest nesting inside an effect openLab does not have. With it, a cue at the deepest group
/// level still fits the JSON parser's recursion limit, so what saves also loads.
pub const MAX_KEPT_EFFECT_DEPTH: usize = 16;

/// One effect of a chain. In a Fade cue: the id of the target's effect it moves, whether it
/// moves it (`on`), and the parameters it moves it to.
#[derive(Clone, Debug, PartialEq)]
pub struct Effect {
    pub id: EffectId,
    /// Off: passed over, its settings kept.
    pub on: bool,
    /// The numbers a Fade cue moves in a picture's effect, a bit per parameter in catalogue
    /// order. 0 everywhere else.
    ticks: u64,
    body: Body,
}

#[derive(Clone, Debug, PartialEq)]
enum Body {
    /// One value per parameter of the kind's catalogue entry, in its order.
    Own(EffectKind, Box<[ParamValue]>),
    /// Shared, so an undo step or a copy of the workspace does not copy a plug-in's state.
    Kept(Arc<Kept>),
}

/// An effect openLab does not have: its kind and every other field but `id` and `on`.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    kind: String,
    fields: Map<String, Value>,
}

impl Effect {
    /// One of openLab's own, on, at its defaults.
    pub fn new(id: EffectId, kind: EffectKind) -> Self {
        let params = kind.params().iter().map(ParamSpec::default_value).collect();
        Self {
            id,
            on: true,
            ticks: 0,
            body: Body::Own(kind, params),
        }
    }

    /// Its kind, or `None` when openLab does not have it.
    pub fn kind(&self) -> Option<EffectKind> {
        match &self.body {
            Body::Own(kind, _) => Some(*kind),
            Body::Kept(_) => None,
        }
    }

    /// Its parameters with their values, in catalogue order. None for one openLab does not have.
    pub fn params(&self) -> impl Iterator<Item = (&'static ParamSpec, ParamValue)> {
        let (specs, values): (&'static [ParamSpec], &[ParamValue]) = match &self.body {
            Body::Own(kind, values) => (kind.params(), values),
            Body::Kept(_) => (&[], &[]),
        };
        specs.iter().zip(values.iter().copied())
    }

    /// The value of parameter `key`, as `band_1.freq`.
    pub fn param(&self, key: &str) -> Option<ParamValue> {
        self.params().find(|(s, _)| s.key == key).map(|(_, v)| v)
    }

    /// Sets parameter `key`, whatever the value ([`Effects::repair`] judges it). `false`: the
    /// effect has no such parameter.
    pub(crate) fn set_param(&mut self, key: &str, value: ParamValue) -> bool {
        let Body::Own(kind, values) = &mut self.body else {
            return false;
        };
        let slot = (kind.params().iter())
            .position(|s| s.key == key)
            .and_then(|i| values.get_mut(i));
        match slot {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    /// The effect in `value`; `damaged` is set when a field had the wrong type and its default
    /// was taken. `None` when `value` is no effect: not an object, or without a kind.
    fn read(value: Value, damaged: &mut bool) -> Option<Self> {
        let Value::Object(mut fields) = value else {
            return None;
        };
        let Some(Value::String(kind)) = fields.remove("kind") else {
            return None;
        };
        // One without an id of its own is given one by `repair`.
        let id = (fields.remove("id"))
            .and_then(|v| v.as_str().and_then(|s| Uuid::parse_str(s).ok()))
            .unwrap_or(Uuid::nil());
        let on = match fields.remove("on") {
            None => true,
            Some(Value::Bool(on)) => on,
            Some(_) => {
                *damaged = true;
                true
            }
        };
        let id = EffectId(id);
        let Some(own) = EffectKind::from_name(&kind) else {
            let body = Body::Kept(Arc::new(Kept { kind, fields }));
            return Some(Self {
                id,
                on,
                ticks: 0,
                body,
            });
        };
        let mut effect = Self::new(id, own);
        effect.on = on;
        match fields.remove("params") {
            None => {}
            Some(Value::Object(params)) => {
                if let Body::Own(_, values) = &mut effect.body {
                    for (spec, slot) in own.params().iter().zip(values.iter_mut()) {
                        read_param(&params, &spec.key, slot, damaged);
                    }
                }
            }
            Some(_) => *damaged = true,
        }
        match fields.remove("fade") {
            None => {}
            Some(Value::Array(keys)) => {
                for key in &keys {
                    if !key.as_str().is_some_and(|key| effect.set_tick(key, true)) {
                        *damaged = true;
                    }
                }
            }
            Some(_) => *damaged = true,
        }
        Some(effect)
    }

    /// The numbers a Fade cue moves in this effect of a picture: their keys, in catalogue order.
    pub fn ticked(&self) -> impl Iterator<Item = &'static str> {
        self.ticked_params().map(|(spec, _)| spec.key.as_ref())
    }

    fn ticked_params(&self) -> impl Iterator<Item = (&'static ParamSpec, ParamValue)> {
        let ticks = self.ticks;
        (self.params().enumerate())
            .filter(move |(i, _)| 1u64.checked_shl(*i as u32).is_some_and(|b| ticks & b != 0))
            .map(|(_, param)| param)
    }

    /// What this entry of a Fade cue moves, and to what: nothing when it is off, else every
    /// parameter of a sound's effect and the ticked numbers of a picture's.
    pub(crate) fn faded(&self) -> impl Iterator<Item = (&'static ParamSpec, ParamValue)> {
        let whole = self.kind().is_some_and(|k| k.medium() == Medium::Sound);
        let all = whole.then(|| self.params()).into_iter().flatten();
        let ticked = (!whole).then(|| self.ticked_params()).into_iter().flatten();
        let on = self.on;
        all.chain(ticked).filter(move |_| on)
    }

    /// Ticks or clears parameter `key` for a Fade. `false`: the effect has no such number.
    pub(crate) fn set_tick(&mut self, key: &str, on: bool) -> bool {
        let Body::Own(kind, _) = &self.body else {
            return false;
        };
        let bit = (kind.params().iter())
            .position(|s| s.key == key && matches!(s.range, ParamRange::Number { .. }))
            .and_then(|i| 1u64.checked_shl(i as u32));
        let Some(bit) = bit else {
            return false;
        };
        if on {
            self.ticks |= bit;
        } else {
            self.ticks &= !bit;
        }
        true
    }

    /// The name of an effect openLab does not have, for a warning: a plug-in's own, else its kind.
    fn missing_name(&self) -> Option<String> {
        let Body::Kept(kept) = &self.body else {
            return None;
        };
        let name = (kept.kind == PLUGIN_KIND)
            .then(|| kept.fields.get("params")?.get("name")?.as_str())
            .flatten()
            .filter(|n| !n.is_empty())
            .unwrap_or(&kept.kind);
        Some(name.chars().take(64).collect())
    }

    /// How long an effect openLab does not have is, when that is past a limit; else 0.
    fn oversize(&self) -> usize {
        let Body::Kept(kept) = &self.body else {
            return 0;
        };
        let state = (kept.fields.get("params"))
            .and_then(|p| p.get("state"))
            .and_then(Value::as_str)
            .map_or(0, str::len);
        let state_over = kept.kind == PLUGIN_KIND && state > MAX_PLUGIN_STATE_BYTES;
        if !state_over && json_len(self, false, MAX_KEPT_EFFECT_BYTES).is_some() {
            return 0;
        }
        json_len(self, false, usize::MAX).unwrap_or(usize::MAX)
    }
}

/// Puts the value `params` holds at `key` into `slot`, which has the default. A value of a type
/// no parameter has is stored as not a number, which `repair` reports and puts right.
fn read_param(params: &Map<String, Value>, key: &str, slot: &mut ParamValue, damaged: &mut bool) {
    let found = match key.split_once('.') {
        None => params.get(key),
        Some((group, field)) => match params.get(group) {
            None => None,
            Some(Value::Object(group)) => group.get(field),
            Some(_) => {
                *damaged = true;
                None
            }
        },
    };
    let Some(found) = found else {
        return;
    };
    *slot = match found {
        Value::Bool(on) => ParamValue::Switch(*on),
        other => ParamValue::Number(other.as_f64().unwrap_or(f64::NAN)),
    };
}

impl Serialize for Effect {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("on", &self.on)?;
        match &self.body {
            Body::Own(kind, values) => {
                map.serialize_entry("kind", kind.name())?;
                map.serialize_entry("params", &Params(kind.params(), values))?;
                if self.ticks != 0 {
                    map.serialize_entry("fade", &self.ticked().collect::<Vec<_>>())?;
                }
            }
            Body::Kept(kept) => {
                map.serialize_entry("kind", &kept.kind)?;
                for (key, value) in &kept.fields {
                    map.serialize_entry(key, value)?;
                }
            }
        }
        map.end()
    }
}

/// One effect on its own, as an edit carries it: what a list would read with a repair is an
/// error, so an edit never brings a default nobody asked for.
impl<'de> Deserialize<'de> for Effect {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut damaged = false;
        Self::read(Value::deserialize(deserializer)?, &mut damaged)
            .filter(|_| !damaged)
            .ok_or_else(|| serde::de::Error::custom("not an effect"))
    }
}

/// Parameters as nested objects: those that share what is before the dot, which stand together
/// in the catalogue, in one object.
struct Params<'a>(&'static [ParamSpec], &'a [ParamValue]);

impl Serialize for Params<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Group<'a>(&'a [(Option<&'static str>, &'static str, ParamValue)]);
        impl Serialize for Group<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_map(self.0.iter().map(|(_, field, value)| (field, value)))
            }
        }
        let all: Vec<_> = (self.0.iter())
            .zip(self.1)
            .map(|(spec, value)| match spec.key.split_once('.') {
                Some((group, field)) => (Some(group), field, *value),
                None => (None, spec.key.as_ref(), *value),
            })
            .collect();
        let mut map = serializer.serialize_map(None)?;
        for run in all.chunk_by(|a, b| a.0.is_some() && a.0 == b.0) {
            match run {
                [(None, field, value)] => map.serialize_entry(field, value)?,
                [(Some(group), ..), ..] => map.serialize_entry(group, &Group(run))?,
                _ => {}
            }
        }
        map.end()
    }
}

/// The effects of a cue or an output, in the order the sound goes through them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effects {
    list: Vec<Effect>,
    /// What was read held something that is no effect, or a field of the wrong type. Cleared by
    /// [`Self::repair`], so nothing in a workspace has it.
    damaged: bool,
}

impl From<Vec<Effect>> for Effects {
    fn from(list: Vec<Effect>) -> Self {
        Self {
            list,
            damaged: false,
        }
    }
}

impl Deref for Effects {
    type Target = [Effect];

    fn deref(&self) -> &[Effect] {
        &self.list
    }
}

impl Serialize for Effects {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.list.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Effects {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut damaged = false;
        let mut list = Vec::new();
        match Value::deserialize(deserializer)? {
            Value::Array(entries) => {
                for entry in entries {
                    match Effect::read(entry, &mut damaged) {
                        Some(effect) => list.push(effect),
                        None => damaged = true,
                    }
                }
            }
            _ => damaged = true,
        }
        Ok(Self { list, damaged })
    }
}

/// Whose effects a list is, which decides how many it may hold and what a repeated id means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffectsOf {
    Cue,
    /// A Fade cue's: each names one of its target's, so one that names none or repeats another
    /// does nothing.
    Fade,
    Output,
}

impl EffectsOf {
    fn limit(self) -> usize {
        match self {
            Self::Cue | Self::Fade => MAX_CUE_EFFECTS,
            Self::Output => MAX_OUTPUT_EFFECTS,
        }
    }
}

/// What is wrong with a list of effects.
#[derive(Clone, Debug, PartialEq)]
pub enum EffectIssue {
    /// Something in it was no effect (left out), or a field had the wrong type (its default).
    Damaged,
    /// More than `limit`: the rest were removed.
    TooMany { limit: usize },
    /// One had no id or an earlier one's: it was given another, or removed from a Fade cue.
    Id,
    /// A parameter's value was not one it may have: the nearest, or the default.
    Param {
        kind: EffectKind,
        param: &'static str,
    },
    /// An effect openLab does not have was nested past [`MAX_KEPT_EFFECT_DEPTH`]: what lay
    /// deeper was removed.
    TooDeep { name: String },
    /// An effect openLab does not have is past [`MAX_KEPT_EFFECT_BYTES`] or
    /// [`MAX_PLUGIN_STATE_BYTES`]: kept as it is; an edit cannot put such a one in.
    TooLarge { name: String },
    /// openLab does not have this effect: kept as it is, and not heard or seen.
    Missing { name: String, medium: Medium },
    /// Effects of a kind of the other medium (a picture's among the sound's, say): removed.
    /// Once a kind, however many there were.
    WrongMedium { kind: EffectKind, count: usize },
}

impl EffectIssue {
    /// Says it of the cue or patch named before it: a repair made on load, or (`refused`) what
    /// is wrong with an edit that was refused.
    pub(crate) fn describe(&self, f: &mut fmt::Formatter<'_>, refused: bool) -> fmt::Result {
        match self {
            Self::Damaged if refused => write!(f, "its effects are not valid"),
            Self::Damaged => write!(
                f,
                "some of its effects were damaged, so what could not be read was left out or set to its default"
            ),
            Self::TooMany { limit } if refused => {
                write!(f, "it can have at most {limit} effects in one place")
            }
            Self::TooMany { limit } => write!(
                f,
                "it had more than {limit} effects in one place, so the extra ones were removed"
            ),
            Self::Id if refused => write!(f, "one of its effects has no id or a repeated one"),
            Self::Id => write!(
                f,
                "one of its effects had no id or a repeated one, so that was corrected"
            ),
            Self::Param { kind, param } => {
                let (kind, param) = (kind.name(), param.replace(['.', '_'], " "));
                if refused {
                    write!(f, "“{param}” of its {kind} effect is not valid")
                } else {
                    write!(
                        f,
                        "“{param}” of its {kind} effect was not valid, so it was corrected"
                    )
                }
            }
            Self::TooDeep { name } if refused => {
                write!(
                    f,
                    "the settings of its effect “{name}” are nested too deeply"
                )
            }
            Self::TooDeep { name } => write!(
                f,
                "the settings of its effect “{name}” were nested too deeply, so the deepest were removed"
            ),
            Self::TooLarge { name } => {
                write!(f, "the settings of its effect “{name}” are too long")?;
                if refused {
                    Ok(())
                } else {
                    write!(f, "; they were kept")
                }
            }
            Self::Missing { name, medium } => {
                let done = match medium {
                    Medium::Sound => "heard",
                    Medium::Picture => "seen",
                };
                write!(
                    f,
                    "its effect “{name}” is not one this openLab has, so it is not {done}; its settings are kept"
                )
            }
            Self::WrongMedium { kind, count } => {
                let kind = kind.name();
                if *count > 1 && !refused {
                    write!(
                        f,
                        "{count} of its {kind} effects did not work where they were, so they were removed"
                    )
                } else if refused {
                    write!(f, "its {kind} effect does not work there")
                } else {
                    write!(
                        f,
                        "its {kind} effect did not work where it was, so it was removed"
                    )
                }
            }
        }
    }
}

impl Effects {
    pub fn get(&self, id: EffectId) -> Option<&Effect> {
        self.list.iter().find(|e| e.id == id)
    }

    /// Sets number `key` of effect `id`, if it is of `kind` and has one, to the nearest it may be.
    pub fn set_number(&mut self, id: EffectId, kind: EffectKind, key: &str, value: f64) {
        let own = (self.list.iter_mut()).find(|e| e.id == id && e.kind() == Some(kind));
        let spec = kind.params().iter().find(|s| s.key == key);
        if let (Some(own), Some(spec)) = (own, spec)
            && matches!(spec.range, ParamRange::Number { .. })
        {
            own.set_param(key, spec.nearest(ParamValue::Number(value)));
        }
    }

    /// Something in what was read is not in the list, or not as it was written. Not told when the
    /// list is written again ([`Command::damaged_effects`](crate::Command::damaged_effects)).
    pub(crate) fn is_damaged(&self) -> bool {
        self.damaged
    }

    pub(crate) fn list_mut(&mut self) -> &mut Vec<Effect> {
        &mut self.list
    }

    /// The effects of a picture the stage host can draw: openLab's own, in order, those
    /// switched off among them (`stage_link`).
    pub fn drawable(&self) -> Vec<Effect> {
        (self.list.iter())
            .filter(|e| e.kind().is_some_and(|k| k.medium() == Medium::Picture))
            .cloned()
            .collect()
    }

    /// Puts right what can be, and says what was wrong, with what is only reported. `medium` is
    /// what the list works on.
    pub(crate) fn repair(&mut self, of: EffectsOf, medium: Medium) -> Vec<EffectIssue> {
        let mut issues = Vec::new();
        if std::mem::take(&mut self.damaged) {
            issues.push(EffectIssue::Damaged);
        }
        // Counted, not listed: a file may hold millions.
        let mut wrong: Vec<(EffectKind, usize)> = Vec::new();
        self.list.retain(|effect| match effect.kind() {
            Some(kind) if kind.medium() != medium => {
                match wrong.iter_mut().find(|(k, _)| *k == kind) {
                    Some((_, count)) => *count += 1,
                    None => wrong.push((kind, 1)),
                }
                false
            }
            _ => true,
        });
        issues.extend(
            (wrong.into_iter()).map(|(kind, count)| EffectIssue::WrongMedium { kind, count }),
        );
        // Only a Fade's effects of a picture have a tick for each number.
        if of != EffectsOf::Fade || medium != Medium::Picture {
            let mut ticked = false;
            for effect in &mut self.list {
                ticked |= std::mem::take(&mut effect.ticks) != 0;
            }
            if ticked {
                issues.push(EffectIssue::Damaged);
            }
        }
        let limit = of.limit();
        if self.list.len() > limit {
            self.list.truncate(limit);
            issues.push(EffectIssue::TooMany { limit });
        }
        let mut taken: HashSet<EffectId> = self.list.iter().map(|e| e.id).collect();
        taken.insert(EffectId(Uuid::nil()));
        let mut seen = HashSet::from([EffectId(Uuid::nil())]);
        let mut repeats = false;
        self.list.retain_mut(|effect| {
            if seen.insert(effect.id) {
                return true;
            }
            repeats = true;
            if of == EffectsOf::Fade {
                return false;
            }
            // Core cannot make ids: the next free number after the old one, the same each time
            // the file is read. At most as many steps as there are effects.
            while !taken.insert(effect.id) {
                effect.id = EffectId(Uuid::from_u128(effect.id.0.as_u128().wrapping_add(1)));
            }
            seen.insert(effect.id);
            true
        });
        if repeats {
            issues.push(EffectIssue::Id);
        }
        for effect in &mut self.list {
            if let Body::Own(kind, values) = &mut effect.body {
                for (spec, value) in kind.params().iter().zip(values.iter_mut()) {
                    let nearest = if of == EffectsOf::Fade && medium == Medium::Picture {
                        spec.nearest_faded(*value)
                    } else {
                        spec.nearest(*value)
                    };
                    if nearest != *value {
                        *value = nearest;
                        issues.push(EffectIssue::Param {
                            kind: *kind,
                            param: spec.key.as_ref(),
                        });
                    }
                }
            }
            let Some(name) = effect.missing_name() else {
                continue;
            };
            if let Body::Kept(kept) = &mut effect.body
                && kept.fields.values().any(|v| too_deep(v, 1))
            {
                let kept = Arc::make_mut(kept);
                kept.fields.values_mut().for_each(|v| cut_depth(v, 1));
                issues.push(EffectIssue::TooDeep { name: name.clone() });
            }
            if effect.oversize() > 0 {
                issues.push(EffectIssue::TooLarge { name: name.clone() });
            }
            issues.push(EffectIssue::Missing { name, medium });
        }
        issues
    }

    /// The length of the effects that are past a size limit, together: an edit of a loaded one
    /// may not make it more.
    pub(crate) fn oversize(&self) -> usize {
        (self.list.iter()).fold(0, |sum: usize, e| sum.saturating_add(e.oversize()))
    }
}

/// Whether `value`, at nesting level `level`, holds a list or object past
/// [`MAX_KEPT_EFFECT_DEPTH`]. The JSON parser bounds the recursion.
fn too_deep(value: &Value, level: usize) -> bool {
    match value {
        Value::Array(items) => {
            level > MAX_KEPT_EFFECT_DEPTH || items.iter().any(|v| too_deep(v, level + 1))
        }
        Value::Object(items) => {
            level > MAX_KEPT_EFFECT_DEPTH || items.values().any(|v| too_deep(v, level + 1))
        }
        _ => false,
    }
}

/// Replaces every list or object past the depth with nothing.
fn cut_depth(value: &mut Value, level: usize) {
    match value {
        Value::Array(_) | Value::Object(_) if level > MAX_KEPT_EFFECT_DEPTH => *value = Value::Null,
        Value::Array(items) => items.iter_mut().for_each(|v| cut_depth(v, level + 1)),
        Value::Object(items) => items.values_mut().for_each(|v| cut_depth(v, level + 1)),
        _ => {}
    }
}

/// The effects of one cue output or device output of a patch, stored as its fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputChain {
    /// 1, or 2: this output and the next go through the effects together, as a stereo pair, and
    /// the next output's own effects are kept but not used. The last output has none to pair
    /// with, and an output is in one pair at most. Absent in a file: 1.
    #[serde(
        default = "one_channel",
        skip_serializing_if = "is_one_channel",
        deserialize_with = "channels"
    )]
    pub channels: u8,
    /// At most [`MAX_OUTPUT_EFFECTS`]. Absent in a file: none.
    #[serde(default, skip_serializing_if = "<[Effect]>::is_empty")]
    pub effects: Effects,
}

impl Default for OutputChain {
    fn default() -> Self {
        Self {
            channels: 1,
            effects: Effects::default(),
        }
    }
}

impl OutputChain {
    /// One channel and no effects: what an output has until it is given some. Effects none of
    /// which could be read are not that: they are refused, never taken for none.
    pub fn is_default(&self) -> bool {
        self.channels == 1 && self.effects.is_empty() && !self.effects.damaged
    }
}

fn one_channel() -> u8 {
    1
}

fn is_one_channel(channels: &u8) -> bool {
    *channels == 1
}

/// Anything but a small whole number is read as 0, which [`repair_pairs`] puts right.
fn channels<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_u64().and_then(|n| n.try_into().ok()).unwrap_or(0))
}

/// Puts right the channel counts of outputs given in order with their numbers: 1 or 2, no pair
/// from the last (`count` outputs there can be), none that overlaps the one before. Whether
/// anything changed.
pub(crate) fn repair_pairs<'a>(
    chains: impl IntoIterator<Item = (usize, &'a mut OutputChain)>,
    count: usize,
) -> bool {
    let mut changed = false;
    // The second output of the pair before.
    let mut paired = None;
    for (output, chain) in chains {
        let may_pair = output.saturating_add(1) < count && paired != Some(output);
        if chain.channels == 2 && may_pair {
            paired = Some(output + 1);
        } else if chain.channels != 1 {
            chain.channels = 1;
            changed = true;
        }
    }
    changed
}
