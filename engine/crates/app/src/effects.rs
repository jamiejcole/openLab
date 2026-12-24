// SPDX-License-Identifier: GPL-3.0-or-later

//! Effects of sound (AUD-16) and of pictures (VID-10) as the app shows them, pure: names, what an
//! edit makes of a cue's list, what a Fade's tabs list, how numbers read, are typed and lie on a
//! slider, and what the graphs draw.

use openlab_core::{
    Command, Cue, CueId, CueKind, CueProperty, Effect, EffectCatalogue, EffectEdit, EffectId,
    EffectKind, Effects, FadeMode, Medium, OutputChain, OutputPatch, ParamRange, ParamSpec,
    ParamValue, PatchId, PatchPlace, PatchProperty, TargetType, Unit,
};
use serde_json::Value;

use crate::cues;
use crate::strings::effects as words;

/// What a list of effects belongs to: a cue, which has one of its sound and one of its picture, or
/// an output of a patch, whose effects every cue that plays through it shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    Cue(CueId, Medium),
    Output(PatchId, PatchPlace),
}

impl Holder {
    /// The cue it is of.
    pub fn cue(self) -> Option<CueId> {
        match self {
            Self::Cue(id, _) => Some(id),
            Self::Output(..) => None,
        }
    }

    pub fn medium(self) -> Medium {
        match self {
            Self::Cue(_, medium) => medium,
            Self::Output(..) => Medium::Sound,
        }
    }

    /// An edit of the effects it holds.
    pub fn edit(self, edit: EffectEdit) -> Command {
        match self {
            Self::Cue(id, list) => cues::set(id, CueProperty::EditEffects { list, edit }),
            Self::Output(id, at) => Command::SetPatchProperty {
                id,
                property: PatchProperty::EditEffects { at, edit },
            },
        }
    }
}

/// The effects and the channel count of the output `at`; `None` for a cue output the patch lacks.
pub fn chain(patch: &OutputPatch, at: PatchPlace) -> Option<OutputChain> {
    match at {
        PatchPlace::Output { output } => patch.outputs.get(output).map(|o| o.chain.clone()),
        PatchPlace::DeviceOutput { device_output } => {
            Some(patch.device_output(device_output).chain)
        }
    }
}

/// The place's number among the outputs of its side, from 0, and the same side's output `number`.
pub fn number_of(at: PatchPlace) -> usize {
    match at {
        PatchPlace::Output { output } => output,
        PatchPlace::DeviceOutput { device_output } => device_output as usize,
    }
}

pub fn beside(at: PatchPlace, number: usize) -> PatchPlace {
    match at {
        PatchPlace::Output { .. } => PatchPlace::Output { output: number },
        PatchPlace::DeviceOutput { .. } => PatchPlace::DeviceOutput {
            device_output: u32::try_from(number).unwrap_or(u32::MAX),
        },
    }
}

/// How an output goes with its neighbours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pairing {
    /// By itself; it can be paired with the next.
    Alone,
    /// By itself, with no next output to pair it with.
    Last,
    /// By itself; the next output is already the first of another pair.
    NextTaken,
    /// The first of a pair: the next goes through its effects with it.
    First,
    /// The second of a pair: it goes through the effects of the one before, its own unused.
    Second,
}

/// How the output `at` is grouped, of `count` outputs shown on its side.
pub fn pairing(patch: &OutputPatch, at: PatchPlace, count: usize) -> Pairing {
    let number = number_of(at);
    let paired = |n: usize| chain(patch, beside(at, n)).is_some_and(|c| c.channels == 2);
    if number.checked_sub(1).is_some_and(paired) {
        Pairing::Second
    } else if paired(number) {
        Pairing::First
    } else if number + 1 >= count {
        Pairing::Last
    } else if paired(number + 1) {
        Pairing::NextTaken
    } else {
        Pairing::Alone
    }
}

/// Puts `property` on the patch where it is of an output's effects, as the engine will.
pub fn edit_patch(patch: &mut OutputPatch, property: &PatchProperty) {
    let (at, change): (_, &dyn Fn(&mut OutputChain)) = match property {
        PatchProperty::Effects { at, value } => {
            (*at, &|c: &mut OutputChain| c.effects.clone_from(value))
        }
        PatchProperty::EditEffects { at, edit } => (*at, &|c: &mut OutputChain| {
            let mut list = c.effects.to_vec();
            apply(&mut list, edit);
            c.effects = list.into();
        }),
        PatchProperty::Channels { at, value } => (*at, &|c: &mut OutputChain| c.channels = *value),
        _ => return,
    };
    match at {
        PatchPlace::Output { output } => {
            if let Some(o) = patch.outputs.get_mut(output) {
                change(&mut o.chain);
            }
        }
        PatchPlace::DeviceOutput { device_output } => {
            let mut entry = patch.device_output(device_output);
            change(&mut entry.chain);
            let list = &mut patch.device_outputs;
            list.retain(|d| d.device_output != device_output);
            if !entry.is_default() {
                let at = list.partition_point(|d| d.device_output < device_output);
                list.insert(at, entry);
            }
        }
    }
}

/// The effects of `medium` a kind holds, to change.
pub fn list_mut(kind: &mut CueKind, medium: Medium) -> Option<&mut Effects> {
    if medium == Medium::Picture {
        return match kind {
            CueKind::Video { picture, .. } | CueKind::Text { picture, .. } => {
                Some(&mut picture.picture_effects)
            }
            CueKind::Fade {
                picture_effects, ..
            } => Some(picture_effects),
            _ => None,
        };
    }
    match kind {
        CueKind::Audio { effects, .. } | CueKind::Mic { effects, .. } => Some(effects),
        CueKind::Fade { effects, .. } => Some(effects),
        CueKind::Video { sound, .. } => Some(&mut sound.effects),
        _ => None,
    }
}

/// A cue's effects of `medium`, in the order its sound or its picture goes through them.
pub fn of(cue: &Cue, medium: Medium) -> Vec<Effect> {
    match medium {
        Medium::Sound => cue.kind.effects(),
        Medium::Picture => cue.kind.picture_effects(),
    }
    .map_or_else(Vec::new, |e| e.to_vec())
}

fn json(effect: &Effect) -> Value {
    serde_json::to_value(effect).unwrap_or_default()
}

/// Its `kind`, also for one this openLab does not have.
fn kind_name(effect: &Effect) -> String {
    match effect.kind() {
        Some(kind) => kind.name().to_owned(),
        None => json(effect)
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}

/// The name shown for the effect: its kind's, or for one openLab lacks the name it carries.
pub fn title(effect: &Effect) -> String {
    if let Some(kind) = effect.kind() {
        return words::kind(kind).to_owned();
    }
    json(effect)
        .pointer("/params/name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map_or_else(
            || words::UNKNOWN.to_owned(),
            |name| name.chars().take(200).collect(),
        )
}

/// `effect` with parameter `key` at `value`; unchanged where it has no such parameter.
pub fn with_param(effect: &Effect, key: &str, value: ParamValue) -> Effect {
    if effect.param(key).is_none() {
        return effect.clone();
    }
    let mut out = json(effect);
    let value = serde_json::to_value(value).unwrap_or_default();
    let Some(params) = out.get_mut("params").and_then(Value::as_object_mut) else {
        return effect.clone();
    };
    match key.split_once('.') {
        Some((group, field)) => {
            let Some(group) = params.get_mut(group).and_then(Value::as_object_mut) else {
                return effect.clone();
            };
            group.insert(field.to_owned(), value);
        }
        None => {
            params.insert(key.to_owned(), value);
        }
    }
    serde_json::from_value(out).unwrap_or_else(|_| effect.clone())
}

/// `effect` as a Fade's entry that moves its number `key`, or does not.
pub fn with_tick(effect: &Effect, key: &str, on: bool) -> Effect {
    let mut ticks: Vec<&str> = effect.ticked().filter(|k| *k != key).collect();
    if on {
        ticks.push(key);
    }
    with_ticks(effect, &ticks)
}

/// `effect` as a Fade's entry that moves the numbers `keys` alone.
fn with_ticks(effect: &Effect, keys: &[&str]) -> Effect {
    let mut out = json(effect);
    let Some(fields) = out.as_object_mut() else {
        return effect.clone();
    };
    fields.insert("fade".to_owned(), keys.to_vec().into());
    serde_json::from_value(out).unwrap_or_else(|_| effect.clone())
}

/// `list` once the engine has made `edit`; an edit it would refuse changes nothing.
pub fn apply(list: &mut Vec<Effect>, edit: &EffectEdit) {
    let find = |list: &[Effect], id: EffectId| list.iter().position(|e| e.id == id);
    match edit {
        EffectEdit::Add { index, effect } => {
            if find(list, effect.id).is_none() {
                list.insert((*index).min(list.len()), effect.clone());
            }
        }
        EffectEdit::Remove { id } => list.retain(|e| e.id != *id),
        EffectEdit::Move { id, index } => {
            if let Some(from) = find(list, *id) {
                let effect = list.remove(from);
                list.insert((*index).min(list.len()), effect);
            }
        }
        EffectEdit::SetOn { id, value } => {
            if let Some(effect) = find(list, *id).and_then(|i| list.get_mut(i)) {
                effect.on = *value;
            }
        }
        EffectEdit::SetParam { id, param, value } => {
            if let Some(effect) = find(list, *id).and_then(|i| list.get_mut(i)) {
                *effect = with_param(effect, param, *value);
            }
        }
        EffectEdit::SetFade { id, param, value } => {
            if let Some(effect) = find(list, *id).and_then(|i| list.get_mut(i)) {
                *effect = with_tick(effect, param, *value);
            }
        }
    }
}

/// Makes `edit`, or puts the whole list there, on the cue's effects of `medium`.
pub fn edit_kind(kind: &mut CueKind, medium: Medium, edit: Result<&EffectEdit, &Effects>) {
    let Some(effects) = list_mut(kind, medium) else {
        return;
    };
    match edit {
        Ok(edit) => {
            let mut list = effects.to_vec();
            apply(&mut list, edit);
            *effects = list.into();
        }
        Err(whole) => effects.clone_from(whole),
    }
}

/// The cue a Fade aims at, where it aims at a cue.
pub fn fade_target(cue: &Cue) -> Option<CueId> {
    match &cue.kind {
        CueKind::Fade { target, .. } if cue.kind.target_type() == TargetType::Cue => *target,
        _ => None,
    }
}

/// What a Fade's effects tab lists: the effects of its target, in the target's order, each with
/// the Fade's own entry for it, and after them the ticked entries the target no longer has.
#[derive(Clone, Debug, PartialEq)]
pub struct FadeEffect {
    /// The Fade's entry, or for one it has none for yet the entry it would start with: not moved,
    /// at defaults.
    pub entry: Effect,
    /// The Fade holds the entry.
    pub stored: bool,
    /// The target has the effect; false: the Fade is broken by it until the box is unticked.
    pub on_target: bool,
}

pub fn fade_list(fade: &[Effect], target: &[Effect]) -> Vec<FadeEffect> {
    let mut out: Vec<FadeEffect> = target
        .iter()
        .map(|effect| {
            let own = fade
                .iter()
                .find(|e| e.id == effect.id && kind_name(e) == kind_name(effect));
            if let Some(own) = own {
                return FadeEffect {
                    entry: own.clone(),
                    stored: true,
                    on_target: true,
                };
            }
            let mut start = effect
                .kind()
                .map_or_else(|| effect.clone(), |kind| Effect::new(effect.id, kind));
            start.on = false;
            FadeEffect {
                entry: start,
                stored: false,
                on_target: true,
            }
        })
        .collect();
    let listed: Vec<EffectId> = out
        .iter()
        .filter(|e| e.stored)
        .map(|e| e.entry.id)
        .collect();
    out.extend(
        fade.iter()
            .filter(|e| e.on && !listed.contains(&e.id))
            .map(|e| FadeEffect {
                entry: e.clone(),
                stored: true,
                on_target: false,
            }),
    );
    out
}

/// The Fade's entries with the values its target's effects have now, each keeping its tick. An
/// effect openLab lacks has no values a Fade can move.
pub fn from_target(fade: &[Effect], target: &[Effect]) -> Vec<Effect> {
    target
        .iter()
        .filter(|e| e.kind().is_some())
        .map(|effect| {
            let mut copy = effect.clone();
            copy.on = fade.iter().any(|e| e.id == effect.id && e.on);
            copy
        })
        .collect()
}

/// Whether the Fade adds its values to its target's.
pub fn is_relative(cue: &Cue) -> bool {
    matches!(
        cue.kind,
        CueKind::Fade {
            mode: FadeMode::Relative,
            ..
        }
    )
}

/// `effect` with every number at 0: what a relative Fade adds to change nothing.
fn unchanging(effect: &Effect) -> Effect {
    (effect.params())
        .filter(|(spec, _)| matches!(spec.range, ParamRange::Number { .. }))
        .fold(effect.clone(), |e, (spec, _)| {
            with_param(&e, &spec.key, ParamValue::Number(0.0))
        })
}

/// What a Fade's Video FX tab lists: the effects of its target's picture, in the target's order,
/// each with the Fade's entry for it, and after them every entry the target lacks. Each number has
/// a tick of its own, so one the Fade holds no entry for starts with none ticked, its numbers at
/// their defaults (`relative`: at no change) and its choices the target's.
pub fn fade_pictures(fade: &[Effect], target: &[Effect], relative: bool) -> Vec<FadeEffect> {
    let mut out: Vec<FadeEffect> = (target.iter())
        .map(|effect| {
            let own = (fade.iter())
                .find(|e| e.id == effect.id && kind_name(e) == kind_name(effect))
                .cloned();
            let stored = own.is_some();
            let entry = own.unwrap_or_else(|| {
                let Some(kind) = effect.kind() else {
                    return effect.clone();
                };
                let mut start = Effect::new(effect.id, kind);
                if relative {
                    start = unchanging(&start);
                }
                (effect.params())
                    .filter(|(spec, _)| matches!(spec.range, ParamRange::Choice { .. }))
                    .fold(start, |e, (spec, value)| with_param(&e, &spec.key, value))
            });
            FadeEffect {
                entry,
                stored,
                on_target: true,
            }
        })
        .collect();
    let listed: Vec<EffectId> = (out.iter())
        .filter(|e| e.stored)
        .map(|e| e.entry.id)
        .collect();
    out.extend(
        (fade.iter())
            .filter(|e| !listed.contains(&e.id))
            .map(|e| FadeEffect {
                entry: e.clone(),
                stored: true,
                on_target: false,
            }),
    );
    out
}

/// The Fade's entries as its target's picture is now, each switched on and keeping its ticks. A
/// `relative` Fade adds, so there "as it is now" is no change.
pub fn pictures_from_target(fade: &[Effect], target: &[Effect], relative: bool) -> Vec<Effect> {
    (target.iter())
        .filter(|e| e.kind().is_some())
        .map(|effect| {
            let own = (fade.iter()).find(|e| e.id == effect.id && e.kind() == effect.kind());
            let ticks: Vec<&str> = own.map_or_else(Vec::new, |e| e.ticked().collect());
            let copy = if relative {
                unchanging(effect)
            } else {
                effect.clone()
            };
            let mut copy = with_ticks(&copy, &ticks);
            copy.on = true;
            copy
        })
        .collect()
}

/// The parameters as a relative Fade holds them: each number an amount added to one, none to
/// start with, at most the width of its range either way.
pub fn amounts(specs: &[ParamSpec]) -> Vec<ParamSpec> {
    (specs.iter().cloned())
        .map(|mut spec| {
            if let ParamRange::Number { min, max, unit, .. } = spec.range {
                spec.range = ParamRange::Number {
                    min: min - max,
                    max: max - min,
                    default: 0.0,
                    unit,
                };
            }
            spec
        })
        .collect()
}

/// What a Fade uses in place of the number its `entry` holds for `spec` (as the Fade's mode has
/// it), where it moves it and it is out of range; `None`: it uses the number held.
pub fn out_of_range(entry: &Effect, spec: &ParamSpec) -> Option<f64> {
    let (min, max, _) = limits(&spec.range)?;
    if !entry.on || !entry.ticked().any(|key| key == spec.key) {
        return None;
    }
    let held = number(entry, &spec.key);
    (held < min || held > max).then(|| held.clamp(min, max))
}

/// The kinds the add menu of a cue's list of `medium` offers.
pub fn offered(catalogue: &EffectCatalogue, medium: Medium) -> Vec<EffectKind> {
    (catalogue.kinds.iter())
        .filter(|k| k.medium == medium)
        .map(|k| k.kind)
        .collect()
}

/// The catalogue's parameters of `kind`.
pub fn specs(catalogue: &EffectCatalogue, kind: EffectKind) -> Option<&[ParamSpec]> {
    catalogue
        .kinds
        .iter()
        .find(|s| s.kind == kind)
        .map(|s| &*s.params)
}

pub fn number(effect: &Effect, key: &str) -> f64 {
    match effect.param(key) {
        Some(ParamValue::Number(v)) => v,
        _ => 0.0,
    }
}

pub fn ticked(effect: &Effect, key: &str) -> bool {
    effect.param(key) == Some(ParamValue::Switch(true))
}

/// The least and most a number may be, and its unit.
pub fn limits(range: &ParamRange) -> Option<(f64, f64, Unit)> {
    match range {
        ParamRange::Number { min, max, unit, .. } if min <= max => Some((*min, *max, *unit)),
        _ => None,
    }
}

/// Whether equal steps of a drag multiply the value: a range that starts above 0 and spans 20
/// times its least or more.
fn logarithmic(min: f64, max: f64) -> bool {
    min > 0.0 && max / min >= 20.0
}

/// How far along its range (0 to 1) `value` lies on a slider.
pub fn position(min: f64, max: f64, value: f64) -> f64 {
    if max <= min {
        return 0.0;
    }
    let v = value.clamp(min, max);
    if logarithmic(min, max) {
        (v / min).ln() / (max / min).ln()
    } else {
        (v - min) / (max - min)
    }
}

/// The value at `position` along the range, rounded as it is shown.
pub fn value_at(min: f64, max: f64, unit: Unit, position: f64) -> f64 {
    let p = position.clamp(0.0, 1.0);
    let v = if logarithmic(min, max) {
        min * (max / min).powf(p)
    } else {
        min + p * (max - min)
    };
    rounded(v, unit).clamp(min, max.max(min))
}

/// The decimals a value of `unit` is shown and dragged with: finer where it is small.
fn decimals(value: f64, unit: Unit) -> usize {
    let size = value.abs();
    match unit {
        Unit::Hz => usize::from(size < 100.0),
        Unit::Db => 1,
        Unit::DbPerOctave => 0,
        Unit::Ms => usize::from(size < 10.0),
        Unit::S | Unit::Ratio | Unit::None | Unit::Stops => {
            if size < 10.0 {
                2
            } else {
                1
            }
        }
        Unit::Percent | Unit::Degrees | Unit::Kelvin => usize::from(size < 100.0),
    }
}

pub fn rounded(value: f64, unit: Unit) -> f64 {
    let scale = [1.0, 10.0, 100.0]
        .get(decimals(value, unit))
        .copied()
        .unwrap_or(1.0);
    (value * scale).round() / scale
}

/// `value` as a box shows it. One stored finer than a drag sets it keeps its own decimals.
pub fn text(value: f64, unit: Unit) -> String {
    let mut places = decimals(value, unit);
    let mut scale = 10f64.powi(i32::try_from(places).unwrap_or(0));
    while places < 4 && (value * scale - (value * scale).round()).abs() > 1e-6 {
        places += 1;
        scale *= 10.0;
    }
    let text = format!("{value:.places$}");
    match text.strip_prefix('-') {
        Some(rest) if rest.parse() == Ok(0.0_f64) => rest.to_owned(),
        _ => text,
    }
}

/// Whether the commas of `t` set off thousands, as in "1,500": every group after one has three
/// digits, and what stands before the first does not start with 0.
fn grouped(t: &str) -> bool {
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    let whole = t.split('.').next().unwrap_or_default();
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or_default();
    (1..=3).contains(&first.len())
        && digits(first)
        && !first.starts_with('0')
        && whole.contains(',')
        && groups.all(|g| g.len() == 3 && digits(g))
}

/// A typed number: the unit after it and `k` for thousands are taken. A comma is the decimal
/// point, but "1,500" is fifteen hundred, never one and a half. In kelvin a K after thousands is
/// the unit.
pub fn typed(text: &str, unit: Unit) -> Option<f64> {
    let mut t = text.trim().to_lowercase().replace('\u{2212}', "-");
    for suffix in [
        "db/oct", "khz", "hz", "db", "ms", "%", ":1", "\u{b0}", "stops", "stop", "ev", "s",
    ] {
        if let Some(rest) = t.strip_suffix(suffix) {
            t = rest.to_owned() + if suffix == "khz" { "k" } else { "" };
            break;
        }
    }
    let t = t.trim();
    let (t, thousands) = match t.strip_suffix('k') {
        Some(rest) => (rest.trim(), true),
        None => (t, false),
    };
    let t = if grouped(t) {
        t.replace(',', "")
    } else {
        t.replace(',', ".")
    };
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit() || "+-.".contains(c)) {
        return None;
    }
    let value: f64 = t.parse().ok()?;
    let thousands = thousands && !(unit == Unit::Kelvin && value.abs() >= 1000.0);
    value
        .is_finite()
        .then_some(if thousands { value * 1000.0 } else { value })
}

/// The equaliser's filters, in the order of their columns.
pub const FILTERS: [&str; 8] = [
    "high_pass",
    "low_shelf",
    "band_1",
    "band_2",
    "band_3",
    "band_4",
    "high_shelf",
    "low_pass",
];
pub const LOWEST: f64 = 20.0;
pub const HIGHEST: f64 = 20_000.0;
/// The engine's most common rate; at another the curve differs only near the top of the range.
const RATE: f64 = 48_000.0;

/// How far across the equaliser's graph `freq` is, 0 to 1, each octave as wide as the next.
pub fn place(freq: f64) -> f64 {
    (freq / LOWEST).ln() / (HIGHEST / LOWEST).ln()
}

pub fn freq_at(place: f64) -> f64 {
    LOWEST * (HIGHEST / LOWEST).powf(place.clamp(0.0, 1.0))
}

/// One stage of the engine's state-variable filter.
struct Stage {
    g: f64,
    k: f64,
    m0: f64,
    m1: f64,
    m2: f64,
}

impl Stage {
    /// How much louder a tone of `freq` leaves than it came, squared.
    fn power(&self, freq: f64) -> f64 {
        let w = (std::f64::consts::PI * freq.min(RATE * 0.499) / RATE).tan() / self.g;
        let (dr, di) = (1.0 - w * w, self.k * w);
        let down = dr * dr + di * di;
        if down <= 0.0 {
            return 0.0;
        }
        let (nr, ni) = (self.m2, self.m1 * w);
        let real = self.m0 + (nr * dr + ni * di) / down;
        let imaginary = (ni * dr - nr * di) / down;
        real * real + imaginary * imaginary
    }
}

/// What an equaliser does to each frequency, worked out as the engine's filters do it.
pub struct Response {
    stages: Vec<Stage>,
    output: f64,
}

impl Response {
    pub fn of(effect: &Effect) -> Self {
        let mut stages = Vec::new();
        for name in FILTERS {
            if !ticked(effect, &format!("{name}.on")) {
                continue;
            }
            let param = |part: &str| number(effect, &format!("{name}.{part}"));
            let freq = param("freq");
            let g = (std::f64::consts::PI * freq.min(RATE * 0.45) / RATE).tan();
            if !g.is_finite() || g <= 0.0 {
                continue;
            }
            let a = 10f64.powf(param("gain") / 40.0);
            let root2 = std::f64::consts::SQRT_2;
            match name {
                "high_pass" | "low_pass" => {
                    let ks: &[f64] = if param("slope") > 12.0 {
                        &[1.847_759_065_022_573_5, 0.765_366_864_730_179_5]
                    } else {
                        &[std::f64::consts::SQRT_2]
                    };
                    for &k in ks {
                        stages.push(if name == "low_pass" {
                            Stage {
                                g,
                                k,
                                m0: 0.0,
                                m1: 0.0,
                                m2: 1.0,
                            }
                        } else {
                            Stage {
                                g,
                                k,
                                m0: 1.0,
                                m1: -k,
                                m2: -1.0,
                            }
                        });
                    }
                }
                "low_shelf" => stages.push(Stage {
                    g: g / a.sqrt(),
                    k: root2,
                    m0: 1.0,
                    m1: root2 * (a - 1.0),
                    m2: a * a - 1.0,
                }),
                "high_shelf" => stages.push(Stage {
                    g: g * a.sqrt(),
                    k: root2,
                    m0: a * a,
                    m1: root2 * (1.0 - a) * a,
                    m2: 1.0 - a * a,
                }),
                _ => {
                    let k = 1.0 / (param("q").max(0.01) * a);
                    stages.push(Stage {
                        g,
                        k,
                        m0: 1.0,
                        m1: k * (a * a - 1.0),
                        m2: 0.0,
                    });
                }
            }
        }
        Self {
            stages,
            output: number(effect, "output"),
        }
    }

    /// The change in dB at `freq`.
    pub fn db(&self, freq: f64) -> f64 {
        let power: f64 = self.stages.iter().map(|s| s.power(freq)).product();
        self.output + 10.0 * power.max(1e-12).log10()
    }
}

/// How loud a sound leaves the compressor for how loud it comes, in dB, as its engine works it
/// out.
pub fn compressed(effect: &Effect, level: f64) -> f64 {
    let over = level - number(effect, "threshold");
    let slope = 1.0 - 1.0 / number(effect, "ratio").max(1.0);
    let half = number(effect, "knee") / 2.0;
    let less = if over <= -half {
        0.0
    } else if over < half {
        slope * (over + half) * (over + half) / (4.0 * half)
    } else {
        slope * over
    };
    let out = level - less + number(effect, "makeup");
    if ticked(effect, "limiter_on") {
        out.min(number(effect, "ceiling"))
    } else {
        out
    }
}

/// The seconds the delay's graph draws: enough for the first echoes, in whole steps.
pub fn delay_seconds(effect: &Effect) -> f64 {
    let wanted = number(effect, "time") / 1000.0 * 6.0;
    [0.2, 0.4, 1.0, 2.0, 4.0, 8.0, 16.0]
        .into_iter()
        .find(|s| *s >= wanted)
        .unwrap_or(16.0)
}

/// Each echo: when (seconds) and how loud (0 to 1).
pub fn echoes(effect: &Effect) -> Vec<(f64, f64)> {
    let time = number(effect, "time") / 1000.0;
    let mut out = Vec::new();
    if time <= 0.0 {
        return out;
    }
    let feedback = number(effect, "feedback") / 100.0;
    let mut level = (number(effect, "mix") / 50.0).min(1.0);
    let mut at = time;
    while at <= delay_seconds(effect) && level > 0.003 && out.len() < 400 {
        out.push((at, level));
        level *= feedback;
        at += time;
    }
    out
}

/// The seconds the reverb's graph draws.
pub fn reverb_seconds(effect: &Effect) -> f64 {
    let wanted = number(effect, "pre_delay") / 1000.0 + number(effect, "decay");
    [0.4, 1.0, 2.0, 4.0, 8.0, 16.0, 24.0]
        .into_iter()
        .find(|s| *s >= wanted)
        .unwrap_or(24.0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::float_cmp)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn id(n: u128) -> EffectId {
        EffectId(Uuid::from_u128(n))
    }

    #[test]
    fn typed_numbers_take_units_commas_and_thousands_and_refuse_words() {
        for (text, value) in [
            ("12", 12.0),
            (" -7,5 dB ", -7.5),
            ("2.5 kHz", 2500.0),
            ("3k", 3000.0),
            ("\u{2212}3", -3.0),
            ("24 dB/oct", 24.0),
            ("350ms", 350.0),
            ("40 %", 40.0),
            ("1,500", 1500.0),
            ("-1,500 ms", -1500.0),
            ("0,125", 0.125),
        ] {
            assert_eq!(typed(text, Unit::None), Some(value), "{text}");
        }
        for text in ["", "loud", "nan", "inf", "1e9", "--", "k", "1,5,0"] {
            assert_eq!(typed(text, Unit::None), None, "{text}");
        }
        for (text, unit, value) in [
            ("6500K", Unit::Kelvin, 6500.0),
            ("6.5k", Unit::Kelvin, 6500.0),
            ("-90\u{b0}", Unit::Degrees, -90.0),
            ("1.5 stops", Unit::Stops, 1.5),
        ] {
            assert_eq!(typed(text, unit), Some(value), "{text}");
        }
        assert_eq!(super::text(70.0, Unit::Hz), "70.0");
        assert_eq!(super::text(240.0, Unit::Hz), "240");
        assert_eq!(super::text(-0.0001, Unit::Db), "-0.0001");
        assert_eq!(super::text(-0.0, Unit::Db), "0.0");
        assert_eq!(super::text(1.4, Unit::None), "1.40");
    }

    #[test]
    fn a_wide_range_is_stepped_by_ratios_and_a_narrow_one_evenly() {
        assert!((position(20.0, 20_000.0, 632.455) - 0.5).abs() < 1e-3);
        assert_eq!(position(-24.0, 24.0, 0.0), 0.5);
        assert_eq!(value_at(-24.0, 24.0, Unit::Db, 2.0), 24.0);
        assert_eq!(value_at(20.0, 20_000.0, Unit::Hz, 0.0), 20.0);
    }

    #[test]
    fn a_fade_lists_its_targets_effects_and_after_them_the_ticked_ones_it_lost() {
        let eq = Effect::new(id(1), EffectKind::Eq);
        let reverb = Effect::new(id(2), EffectKind::Reverb);
        let lost = Effect::new(id(3), EffectKind::Delay);
        let mut unticked_lost = Effect::new(id(4), EffectKind::Delay);
        unticked_lost.on = false;
        let fade = [eq.clone(), lost, unticked_lost];
        let list = fade_list(&fade, &[reverb.clone(), eq.clone()]);
        let seen: Vec<_> = list
            .iter()
            .map(|e| (e.entry.id, e.entry.on, e.stored, e.on_target))
            .collect();
        assert_eq!(
            seen,
            [
                (id(2), false, false, true),
                (id(1), true, true, true),
                (id(3), true, true, false)
            ]
        );
        let taken = from_target(&fade, &[reverb, eq]);
        assert_eq!(
            taken.iter().map(|e| (e.id, e.on)).collect::<Vec<_>>(),
            [(id(2), false), (id(1), true)]
        );
    }

    #[test]
    fn a_fade_lists_its_targets_picture_effects_with_a_tick_a_number() {
        let set = |e: &Effect, key: &str, v: f64| with_param(e, key, ParamValue::Number(v));
        let colour = set(&Effect::new(id(1), EffectKind::Colour), "saturation", 0.5);
        let tint = set(&Effect::new(id(2), EffectKind::Tint), "mode", 1.0);
        let mut off = with_tick(&colour, "contrast", true);
        off.on = false;
        let lost = Effect::new(id(3), EffectKind::Gamma);
        let fade = [off.clone(), lost];
        let target = [tint.clone(), colour.clone()];

        let list = fade_pictures(&fade, &target, true);
        let seen: Vec<_> = (list.iter())
            .map(|e| (e.entry.id, e.stored, e.on_target))
            .collect();
        assert_eq!(
            seen,
            [
                (id(2), false, true),
                (id(1), true, true),
                (id(3), true, false)
            ]
        );
        assert_eq!(number(&list[0].entry, "amount"), 0.0, "no change");
        assert_eq!(number(&list[0].entry, "mode"), 1.0, "the target's");
        assert_eq!(list[1].entry, off);
        let absolute = fade_pictures(&[], &target, false);
        assert_eq!(number(&absolute[1].entry, "saturation"), 1.0, "a default");

        let taken = pictures_from_target(&fade, &target, false);
        assert!(taken.iter().all(|e| e.on));
        assert_eq!(taken[1].ticked().collect::<Vec<_>>(), ["contrast"]);
        assert_eq!(number(&taken[1], "saturation"), 0.5);
        let added = pictures_from_target(&fade, &target, true);
        assert_eq!(number(&added[1], "saturation"), 0.0);
        assert_eq!(number(&added[0], "mode"), 1.0);
    }

    #[test]
    fn a_ticked_number_out_of_the_modes_range_says_what_is_used_instead() {
        let specs = EffectKind::Colour.params();
        let contrast = specs.iter().find(|s| s.key == "contrast").unwrap();
        let held = with_param(
            &Effect::new(id(1), EffectKind::Colour),
            "contrast",
            ParamValue::Number(-0.5),
        );
        assert_eq!(out_of_range(&held, contrast), None, "it is not moved");
        let mut ticked = with_tick(&held, "contrast", true);
        assert_eq!(out_of_range(&ticked, contrast), Some(0.0));
        let relative = amounts(specs);
        let amount = relative.iter().find(|s| s.key == "contrast").unwrap();
        assert_eq!(limits(&amount.range), Some((-4.0, 4.0, Unit::None)));
        assert_eq!(out_of_range(&ticked, amount), None);
        ticked.on = false;
        assert_eq!(out_of_range(&ticked, contrast), None);
    }

    #[test]
    fn edits_are_applied_as_the_engine_applies_them() {
        let mut list = vec![Effect::new(id(1), EffectKind::Eq)];
        apply(
            &mut list,
            &EffectEdit::Add {
                index: 9,
                effect: Effect::new(id(2), EffectKind::Delay),
            },
        );
        apply(
            &mut list,
            &EffectEdit::SetParam {
                id: id(1),
                param: "band_1.gain".into(),
                value: ParamValue::Number(-6.0),
            },
        );
        apply(
            &mut list,
            &EffectEdit::Move {
                id: id(2),
                index: 0,
            },
        );
        assert_eq!(list[0].id, id(2));
        assert_eq!(list[1].param("band_1.gain"), Some(ParamValue::Number(-6.0)));
        apply(&mut list, &EffectEdit::Remove { id: id(2) });
        assert_eq!(list.len(), 1);

        let mut list = vec![Effect::new(id(1), EffectKind::Colour)];
        let tick = |param: &str, value| EffectEdit::SetFade {
            id: id(1),
            param: param.into(),
            value,
        };
        for edit in [
            tick("hue", true),
            tick("contrast", true),
            tick("hue", false),
        ] {
            apply(&mut list, &edit);
        }
        assert_eq!(list[0].ticked().collect::<Vec<_>>(), ["contrast"]);
    }

    #[test]
    fn the_curve_is_down_by_a_bands_gain_at_its_frequency_and_flat_far_from_it() {
        let mut eq = Effect::new(id(1), EffectKind::Eq);
        for (key, value) in [
            ("band_1.on", ParamValue::Switch(true)),
            ("band_1.freq", ParamValue::Number(1000.0)),
            ("band_1.gain", ParamValue::Number(-12.0)),
        ] {
            eq = with_param(&eq, key, value);
        }
        let response = Response::of(&eq);
        assert!((response.db(1000.0) + 12.0).abs() < 0.1);
        assert!(response.db(40.0).abs() < 0.3);
    }

    /// The graphs' spans are the Mac's: 0.2 and 0.4 s for the shortest.
    #[test]
    fn a_short_delay_and_reverb_are_drawn_over_the_macs_spans() {
        let set =
            |effect: Effect, key: &str, v: f64| with_param(&effect, key, ParamValue::Number(v));
        let delay = |ms| delay_seconds(&set(Effect::new(id(1), EffectKind::Delay), "time", ms));
        assert_eq!([30.0, 60.0, 100.0].map(delay), [0.2, 0.4, 1.0]);
        let reverb = |s| {
            let short = set(Effect::new(id(2), EffectKind::Reverb), "pre_delay", 0.0);
            reverb_seconds(&set(short, "decay", s))
        };
        assert_eq!([0.3, 0.5].map(reverb), [0.4, 1.0]);
    }

    /// A patch with `count` cue outputs, those of `pairs` paired with the next.
    fn patch(count: usize, pairs: &[usize]) -> OutputPatch {
        let output = |n| openlab_core::PatchOutput {
            name: String::new(),
            level_db: 0.0,
            mute: false,
            polarity_inverted: false,
            chain: OutputChain {
                channels: if pairs.contains(&n) { 2 } else { 1 },
                ..OutputChain::default()
            },
        };
        OutputPatch {
            id: PatchId(uuid::Uuid::from_u128(1)),
            name: "Main".into(),
            outputs: (0..count).map(output).collect(),
            master_db: 0.0,
            crosspoints: Vec::new(),
            device_outputs: Vec::new(),
        }
    }

    #[test]
    fn an_output_pairs_with_a_next_one_that_is_in_no_pair() {
        use Pairing::{Alone, First, Last, NextTaken, Second};
        let patch = patch(6, &[2]);
        let all = (0..6).map(|output| pairing(&patch, PatchPlace::Output { output }, 6));
        let all: Vec<Pairing> = all.collect();
        assert_eq!(all, [Alone, NextTaken, First, Second, Alone, Last]);
    }

    /// A device output is listed, in order, only while it holds something.
    #[test]
    fn an_edit_of_a_device_outputs_effects_lists_it_and_takes_it_out_again() {
        let mut patch = patch(2, &[]);
        let at = |device_output| PatchPlace::DeviceOutput { device_output };
        for d in [4, 1] {
            let edit = PatchProperty::Channels {
                at: at(d),
                value: 2,
            };
            edit_patch(&mut patch, &edit);
        }
        let effect = Effect::new(id(1), EffectKind::Delay);
        let add = EffectEdit::Add { index: 0, effect };
        edit_patch(
            &mut patch,
            &PatchProperty::EditEffects {
                at: at(1),
                edit: add,
            },
        );
        let listed = |p: &OutputPatch| -> Vec<u32> {
            p.device_outputs.iter().map(|d| d.device_output).collect()
        };
        assert_eq!(listed(&patch), [1, 4]);
        assert_eq!(chain(&patch, at(1)).map(|c| c.effects.len()), Some(1));
        let alone = PatchProperty::Channels {
            at: at(4),
            value: 1,
        };
        edit_patch(&mut patch, &alone);
        assert_eq!(listed(&patch), [1]);
    }
}
