// SPDX-License-Identifier: GPL-3.0-or-later

//! The levels a tab of faders and boxes shows, and what each of its controls does to them: an
//! Audio or Video cue's levels or its trims, or the levels a Fade cue moves its target to.

use std::collections::BTreeMap;

use openlab_core::{
    Crosspoint, Cue, CueKind, CueLevels, CueOutput, FadeCrosspoint, LevelLimits, MAX_CHANNELS,
    MAX_CUE_OUTPUTS, PatchCrosspoint, SILENCE_DB, TargetType, Workspace,
};

use crate::strings;

/// One level: a box of the tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Main,
    Output(u32),
    Input(u32),
    Cross(u32, u32),
}

/// Which of a cue's levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// What a cue plays at.
    Cue,
    /// The trims of the same cue, with the mutes and gangs of its levels.
    Trim,
    /// What a Fade moves another cue's levels to. A level it leaves alone is `None`.
    Fade,
    /// What a Fade moves a patch's routing to: the outputs are the device's, and a row is a cue
    /// output of the patch.
    Patch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    pub db: Option<f64>,
    pub mute: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Levels {
    pub side: Side,
    pub main: Option<f64>,
    pub outputs: Vec<Level>,
    /// By row, then output. An Audio cue's that are not listed are silent.
    pub crosses: BTreeMap<(u32, u32), Level>,
    pub gangs: Vec<Vec<u32>>,
    pub inputs: Vec<Option<f64>>,
}

fn at<T>(list: &[T], index: u32) -> Option<&T> {
    list.get(index as usize)
}

/// Drops the entries at the end that say nothing.
fn trimmed<T: PartialEq>(mut list: Vec<T>, nothing: &T) -> Vec<T> {
    while list.last() == Some(nothing) {
        list.pop();
    }
    list
}

impl Levels {
    /// The levels of a cue that has sound, or of a Fade.
    pub fn of(kind: &CueKind) -> Option<Self> {
        let mut new = Self {
            side: Side::Cue,
            main: None,
            outputs: Vec::new(),
            crosses: BTreeMap::new(),
            gangs: Vec::new(),
            inputs: Vec::new(),
        };
        let only = |db: &Option<f64>| Level {
            db: *db,
            mute: false,
        };
        match kind {
            CueKind::Fade {
                target_type: TargetType::Patch,
                patch_levels,
                ..
            } => {
                new.side = Side::Patch;
                new.main = patch_levels.master_db;
                new.outputs = patch_levels.device_output_db.iter().map(only).collect();
                let crosses = patch_levels.crosspoints.iter();
                new.crosses = crosses.map(|c| (c.key(), only(&Some(c.db)))).collect();
            }
            CueKind::Fade { levels, .. } => {
                new.side = Side::Fade;
                new.main = levels.master_db;
                new.outputs = levels.output_db.iter().map(only).collect();
                let crosses = levels.crosspoints.iter();
                new.crosses = crosses
                    .map(|c| ((c.input, c.output), only(&Some(c.db))))
                    .collect();
                new.gangs.clone_from(&levels.gangs);
                new.inputs.clone_from(&levels.input_db);
            }
            _ => {
                let levels = kind.levels()?;
                new.main = Some(levels.master_db);
                let level = |db, mute| Level { db: Some(db), mute };
                new.outputs = levels.outputs.iter().map(|o| level(o.db, o.mute)).collect();
                let crosses = levels.crosspoints.iter();
                new.crosses = crosses
                    .map(|c| ((c.input, c.output), level(c.db, c.mute)))
                    .collect();
                new.gangs.clone_from(&levels.gangs);
                new.inputs = levels.input_db.iter().copied().map(Some).collect();
            }
        }
        Some(new)
    }

    /// The trims of a cue that has sound.
    pub fn trims(kind: &CueKind) -> Option<Self> {
        let levels = kind.levels()?;
        let mut new = Self::of(kind)?;
        new.side = Side::Trim;
        new.main = Some(levels.trim_db);
        new.inputs.clear();
        new.pad(levels.output_trim_db.len());
        for (i, output) in new.outputs.iter_mut().enumerate() {
            output.db = Some(levels.output_trim_db.get(i).copied().unwrap_or(0.0));
        }
        Some(new)
    }

    /// Puts them in a cue, which keeps everything else it has.
    pub fn write(&self, kind: &mut CueKind) {
        let dbs = || trimmed(self.outputs.iter().map(|o| o.db).collect(), &None);
        match kind {
            CueKind::Fade {
                levels,
                patch_levels,
                ..
            } => match self.side {
                Side::Patch => {
                    patch_levels.master_db = self.main;
                    patch_levels.device_output_db = dbs();
                    let crosses = self.crosses.iter();
                    patch_levels.crosspoints = crosses
                        .filter_map(|((output, device_output), level)| {
                            Some(PatchCrosspoint {
                                output: *output,
                                device_output: *device_output,
                                db: level.db?,
                            })
                        })
                        .collect();
                }
                Side::Fade => {
                    levels.master_db = self.main;
                    levels.output_db = dbs();
                    let crosses = self.crosses.iter();
                    levels.crosspoints = crosses
                        .filter_map(|((input, output), level)| {
                            Some(FadeCrosspoint {
                                input: *input,
                                output: *output,
                                db: level.db?,
                            })
                        })
                        .collect();
                    *levels.gangs = self.gangs.clone();
                    *levels.input_db = trimmed(self.inputs.clone(), &None);
                }
                Side::Cue | Side::Trim => {}
            },
            _ => match (self.side, kind.levels_mut()) {
                (Side::Cue, Some(levels)) => self.write_cue(levels),
                (Side::Trim, Some(levels)) => self.write_trims(levels),
                _ => {}
            },
        }
    }

    /// Puts these levels of a cue that has sound on another, or on a Fade as what it fades to. A
    /// cue keeps its trims and its own outputs: a level for one it lacks is left out, one these
    /// lack stays. A Fade keeps its gangs, and takes no mutes.
    pub fn paste_onto(&self, kind: &mut CueKind) {
        let mut new = self.clone();
        if let CueKind::Fade { levels, .. } = kind {
            new.side = Side::Fade;
            new.gangs.clone_from(&levels.gangs);
            new.take(self, self.inputs.len() as u32);
        } else if let Some(own) = Self::of(kind) {
            new = self.fitted_to(&own);
        }
        new.write(kind);
    }

    /// These levels for a cue with `own`'s outputs.
    fn fitted_to(&self, own: &Self) -> Self {
        let mut new = self.clone();
        let count = own.outputs.len();
        new.outputs.truncate(count);
        new.outputs
            .extend(own.outputs.iter().copied().skip(self.outputs.len()));
        for gang in &mut new.gangs {
            gang.retain(|o| (*o as usize) < count);
        }
        new.gangs.retain(|g| !g.is_empty());
        new
    }

    fn write_cue(&self, levels: &mut CueLevels) {
        levels.master_db = self.main.unwrap_or(SILENCE_DB);
        let outputs = self.outputs.iter().map(|o| CueOutput {
            db: o.db.unwrap_or(SILENCE_DB),
            mute: o.mute,
        });
        levels.outputs = outputs.collect();
        let crosses = self.crosses.iter();
        levels.crosspoints = crosses
            .map(|((input, output), level)| Crosspoint {
                input: *input,
                output: *output,
                db: level.db.unwrap_or(SILENCE_DB),
                mute: level.mute,
            })
            .collect();
        levels.gangs.clone_from(&self.gangs);
        let inputs = self.inputs.iter().map(|db| db.unwrap_or(0.0)).collect();
        levels.input_db = trimmed(inputs, &0.0);
    }

    /// The trims, and the mutes and gangs either tab sets.
    fn write_trims(&self, levels: &mut CueLevels) {
        levels.trim_db = self.main.unwrap_or(0.0);
        let trims = self.outputs.iter().map(|o| o.db.unwrap_or(0.0)).collect();
        levels.output_trim_db = trimmed(trims, &0.0);
        for (i, output) in self.outputs.iter().enumerate() {
            if output.mute && levels.outputs.len() <= i {
                let silent = CueOutput {
                    db: SILENCE_DB,
                    mute: false,
                };
                levels.outputs.resize(i + 1, silent);
            }
            if let Some(own) = levels.outputs.get_mut(i) {
                own.mute = output.mute;
            }
        }
        for cross in &mut levels.crosspoints {
            if let Some(level) = self.crosses.get(&(cross.input, cross.output)) {
                cross.mute = level.mute;
            }
        }
        levels.gangs.clone_from(&self.gangs);
    }

    pub fn is_fade(&self) -> bool {
        matches!(self.side, Side::Fade | Side::Patch)
    }

    /// What an output not listed is at.
    fn unlisted(&self) -> Option<f64> {
        match self.side {
            Side::Cue => Some(SILENCE_DB),
            Side::Trim => Some(0.0),
            Side::Fade | Side::Patch => None,
        }
    }

    fn pad(&mut self, len: usize) {
        if self.outputs.len() < len {
            let db = self.unlisted();
            self.outputs.resize(len, Level { db, mute: false });
        }
    }

    /// `None`: the Fade leaves it alone.
    pub fn db(&self, slot: Slot) -> Option<f64> {
        let silent = (!self.is_fade()).then_some(SILENCE_DB);
        match slot {
            Slot::Main => self.main,
            Slot::Output(o) => at(&self.outputs, o).map_or(self.unlisted(), |l| l.db),
            Slot::Cross(i, o) => self.crosses.get(&(i, o)).map_or(silent, |l| l.db),
            Slot::Input(i) => at(&self.inputs, i)
                .copied()
                .unwrap_or((!self.is_fade()).then_some(0.0)),
        }
    }

    pub fn muted(&self, slot: Slot) -> bool {
        match slot {
            Slot::Output(o) => at(&self.outputs, o).is_some_and(|l| l.mute),
            Slot::Cross(i, o) => self.crosses.get(&(i, o)).is_some_and(|l| l.mute),
            Slot::Main | Slot::Input(_) => false,
        }
    }

    /// Whether there is something to mute: an output, or a route that exists.
    pub fn can_mute(&self, slot: Slot) -> bool {
        !self.is_fade()
            && match slot {
                Slot::Output(_) => true,
                Slot::Cross(i, o) => self.crosses.contains_key(&(i, o)),
                Slot::Main | Slot::Input(_) => false,
            }
    }

    pub fn any_mute(&self) -> bool {
        self.outputs
            .iter()
            .chain(self.crosses.values())
            .any(|l| l.mute)
    }

    /// Whether the cue plays through any route.
    pub fn routed(&self) -> bool {
        let mut crosses = self.crosses.values();
        crosses.any(|l| !l.mute && l.db.is_some_and(|db| db > SILENCE_DB))
    }

    /// How many rows and outputs it names.
    pub fn extent(&self) -> (u32, u32) {
        let rows = self.crosses.keys().map(|(i, _)| i + 1).max();
        let columns = self.crosses.keys().map(|(_, o)| o + 1).max();
        let inputs = trimmed(self.inputs.clone(), &None).len() as u32;
        (
            rows.unwrap_or(0).max(inputs),
            columns.unwrap_or(0).max(self.outputs.len() as u32),
        )
    }

    /// The gang an output is in, by its place among them.
    pub fn gang(&self, output: u32) -> Option<usize> {
        self.gangs.iter().position(|g| g.contains(&output))
    }

    /// Sets a level. The others of an output's gang move by as much, each held within the limits
    /// by itself; a drag takes none of them past 0 dB. One that a Fade leaves alone comes in at
    /// the level set.
    pub fn set(&mut self, slot: Slot, db: f64, drag: bool, limits: LevelLimits) {
        let db = limits.apply(db);
        match slot {
            Slot::Main => self.main = Some(db),
            Slot::Output(o) if o < MAX_CUE_OUTPUTS => self.set_output(o, db, drag, limits),
            Slot::Cross(i, o) if i < MAX_CHANNELS && o < MAX_CUE_OUTPUTS => {
                let mute = self.muted(slot);
                if !self.is_fade() && db <= SILENCE_DB && !mute {
                    // One that is not listed is silent.
                    self.crosses.remove(&(i, o));
                } else {
                    self.crosses.insert((i, o), Level { db: Some(db), mute });
                }
            }
            Slot::Input(i) if i < MAX_CHANNELS => {
                let (none, db) = if self.is_fade() {
                    (None, db.min(0.0))
                } else {
                    (Some(0.0), db)
                };
                let i = i as usize;
                if self.inputs.len() <= i {
                    self.inputs.resize(i + 1, none);
                }
                if let Some(input) = self.inputs.get_mut(i) {
                    *input = Some(db);
                }
            }
            _ => {}
        }
    }

    fn set_output(&mut self, output: u32, db: f64, drag: bool, limits: LevelLimits) {
        // Silence is the bottom of a fader's travel, not far below it.
        let travel = |db: f64| db.max(limits.min_db);
        let moved = travel(db) - travel(self.db(Slot::Output(output)).unwrap_or(db));
        let gang = self.gang(output).and_then(|g| self.gangs.get(g)).cloned();
        self.pad(output as usize + 1);
        if self.is_fade()
            && let Some(last) = gang.iter().flatten().max()
        {
            self.pad(*last as usize + 1);
        }
        for member in gang.iter().flatten().filter(|m| **m != output) {
            let Some(level) = self.outputs.get_mut(*member as usize) else {
                continue;
            };
            level.db = Some(match level.db {
                None => db,
                Some(was) => {
                    let to = travel(was) + moved;
                    limits.apply(if drag { to.min(was.max(0.0)) } else { to })
                }
            });
        }
        if let Some(level) = self.outputs.get_mut(output as usize) {
            level.db = Some(db);
        }
    }

    pub fn set_mute(&mut self, slot: Slot, mute: bool) {
        if !self.can_mute(slot) {
            return;
        }
        match slot {
            Slot::Output(o) if o < MAX_CUE_OUTPUTS => {
                if mute {
                    self.pad(o as usize + 1);
                }
                if let Some(level) = self.outputs.get_mut(o as usize) {
                    level.mute = mute;
                }
            }
            Slot::Cross(i, o) => {
                if let Some(level) = self.crosses.get_mut(&(i, o)) {
                    level.mute = mute;
                }
            }
            _ => {}
        }
    }

    pub fn clear_mutes(&mut self) {
        let levels = self.outputs.iter_mut().chain(self.crosses.values_mut());
        levels.for_each(|l| l.mute = false);
    }

    /// The Fade leaves this level alone.
    pub fn leave(&mut self, slot: Slot) {
        match slot {
            Slot::Main => self.main = None,
            Slot::Output(o) => {
                if let Some(level) = self.outputs.get_mut(o as usize) {
                    level.db = None;
                }
            }
            Slot::Cross(i, o) => {
                self.crosses.remove(&(i, o));
            }
            Slot::Input(i) => {
                if let Some(input) = self.inputs.get_mut(i as usize) {
                    *input = None;
                }
            }
        }
    }

    /// Everything silent; a Fade moves nothing.
    pub fn silence(&mut self) {
        self.crosses.clear();
        if self.is_fade() {
            self.main = None;
            self.outputs.clear();
            self.inputs.clear();
        } else {
            self.main = Some(SILENCE_DB);
            let silent = |l: &mut Level| l.db = Some(SILENCE_DB);
            self.outputs.iter_mut().for_each(silent);
        }
    }

    /// As a new cue has them: the workspace's own new Audio cue's, or everything at 0 dB with
    /// file channel n on output n. Gangs are kept.
    pub fn reset(&mut self, template: Option<&Self>) {
        let unity = Level {
            db: Some(0.0),
            mute: false,
        };
        let count = self.outputs.len() as u32;
        if let Some(template) = template {
            self.main = template.main;
            self.inputs.clone_from(&template.inputs);
            for (i, output) in self.outputs.iter_mut().enumerate() {
                *output = template.outputs.get(i).copied().unwrap_or(unity);
            }
            self.crosses.clone_from(&template.crosses);
            self.crosses.retain(|(_, o), _| *o < count);
        } else {
            self.main = Some(0.0);
            self.inputs.clear();
            self.outputs.fill(unity);
            let both = 0..count.min(MAX_CHANNELS);
            self.crosses = both.map(|n| ((n, n), unity)).collect();
        }
    }

    /// Puts an output in the gang of a letter (a letter no gang has starts one), or in none. The
    /// letters follow the gangs' order, so they close up when one empties.
    pub fn set_gang(&mut self, output: u32, letter: &str) {
        let bound = if self.is_fade() {
            MAX_CUE_OUTPUTS
        } else {
            self.outputs.len() as u32
        };
        if output >= bound {
            return;
        }
        let letter = letter.trim().chars().next().map(|c| c.to_ascii_uppercase());
        let wanted = letter
            .filter(char::is_ascii_uppercase)
            .map(|c| c as usize - 'A' as usize);
        for gang in &mut self.gangs {
            gang.retain(|o| *o != output);
        }
        if let Some(wanted) = wanted {
            match self.gangs.get_mut(wanted).filter(|g| !g.is_empty()) {
                Some(gang) => {
                    gang.push(output);
                    gang.sort_unstable();
                }
                None => self.gangs.push(vec![output]),
            }
        }
        self.gangs.retain(|g| !g.is_empty());
    }

    /// A Fade moves every level of `target` to what it is now, its routes that sound and the
    /// first `inputs` file channels among them.
    pub fn take(&mut self, target: &Self, inputs: u32) {
        let unmuted = |db| Level { db, mute: false };
        self.main = target.main;
        self.outputs = target.outputs.iter().map(|o| unmuted(o.db)).collect();
        self.crosses = target
            .crosses
            .iter()
            .filter(|(_, l)| l.db.is_some_and(|db| db > SILENCE_DB))
            .map(|(key, l)| (*key, unmuted(l.db)))
            .collect();
        self.inputs = (0..inputs.min(MAX_CHANNELS))
            .map(|i| target.db(Slot::Input(i)).map(|db| db.min(0.0)))
            .collect();
    }
}

pub fn gang_letter(gang: usize) -> char {
    char::from(b'A' + (gang % 26) as u8)
}

/// The levels the workspace gives a new Audio cue, when it has its own.
pub fn template(workspace: &Workspace) -> Option<Levels> {
    let cue: &Cue = workspace.settings.cue_templates.get("audio")?;
    Levels::of(&cue.kind)
}

pub fn text(db: f64) -> String {
    if db.is_nan() || db <= SILENCE_DB {
        return strings::SILENT.to_owned();
    }
    let text = format!("{db:.1}");
    if text == "-0.0" {
        "0.0".to_owned()
    } else {
        text
    }
}

/// The level typed text means, before any limit: a number with no sign is below 0 dB. `None` for
/// text that is not a number.
pub fn number(text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase().replace(',', ".");
    let text = text.strip_suffix("db").unwrap_or(&text).trim();
    let db: f64 = text.parse().ok().filter(|db: &f64| !db.is_nan())?;
    let signed = text.starts_with(['+', '-']);
    Some(if signed || db == 0.0 { db } else { -db })
}

/// The level typed in a box, within the limits: text that is no number, or none at all, is
/// silence, as in the macOS app. `None` for white space alone, which changes nothing.
pub fn typed(text: &str, limits: LevelLimits) -> Option<f64> {
    if !text.is_empty() && text.trim().is_empty() {
        return None;
    }
    Some(limits.apply(number(text).unwrap_or(SILENCE_DB)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    const LIMITS: LevelLimits = LevelLimits {
        max_db: 12.0,
        min_db: -60.0,
    };

    fn audio() -> Levels {
        let mut levels = Levels {
            side: Side::Cue,
            main: Some(0.0),
            outputs: vec![Level::default(); 3],
            crosses: BTreeMap::new(),
            gangs: vec![vec![0, 1]],
            inputs: Vec::new(),
        };
        levels.reset(None);
        levels
    }

    #[test]
    fn typed_levels_are_below_zero_unless_signed() {
        assert_eq!(number("6"), Some(-6.0));
        assert_eq!(number("+6 dB"), Some(6.0));
        assert_eq!(number("-3,5"), Some(-3.5));
        assert_eq!(number("loud"), None);
        assert_eq!(text(-0.01), "0.0");
        assert_eq!(text(SILENCE_DB), strings::SILENT);
    }

    #[test]
    fn a_gang_moves_together_and_each_member_stops_at_its_own_limit() {
        let mut levels = audio();
        levels.set(Slot::Output(1), -50.0, false, LIMITS);
        assert_eq!(levels.db(Slot::Output(0)), Some(-50.0));
        levels.gangs.clear();
        levels.set(Slot::Output(0), -10.0, false, LIMITS);
        levels.gangs = vec![vec![0, 1]];
        levels.set(Slot::Output(0), -30.0, true, LIMITS);
        assert_eq!(levels.db(Slot::Output(1)), Some(SILENCE_DB));
        // From silence it comes up from the bottom of the fader.
        levels.set(Slot::Output(0), -20.0, true, LIMITS);
        assert_eq!(levels.db(Slot::Output(1)), Some(-50.0));
        assert_eq!(levels.db(Slot::Output(2)), Some(0.0));
        levels.set(Slot::Output(1), 0.0, true, LIMITS);
        assert_eq!(levels.db(Slot::Output(0)), Some(0.0));
    }

    #[test]
    fn gangs_are_lettered_in_order_and_an_output_is_in_one() {
        let mut levels = audio();
        levels.set_gang(2, "c");
        assert_eq!(levels.gangs, [vec![0, 1], vec![2]]);
        levels.set_gang(1, "B");
        levels.set_gang(0, "");
        assert_eq!(levels.gangs, [vec![1, 2]]);
        assert_eq!(levels.gang(2).map(gang_letter), Some('A'));
    }

    #[test]
    fn a_fade_takes_its_targets_levels_and_can_leave_one_alone() {
        let mut target = audio();
        target.set(Slot::Input(1), -4.0, false, LIMITS);
        let mut fade = Levels {
            side: Side::Fade,
            main: None,
            outputs: Vec::new(),
            crosses: BTreeMap::new(),
            gangs: Vec::new(),
            inputs: Vec::new(),
        };
        fade.take(&target, 2);
        assert_eq!(fade.inputs, [Some(0.0), Some(-4.0)]);
        assert_eq!(fade.crosses.len(), 3);
        fade.leave(Slot::Cross(1, 1));
        assert_eq!(fade.db(Slot::Cross(1, 1)), None);
        fade.gangs = vec![vec![3, 4]];
        fade.set(Slot::Output(3), -12.0, false, LIMITS);
        assert_eq!(fade.db(Slot::Output(4)), Some(-12.0));
        fade.silence();
        assert_eq!(fade.extent(), (0, 0));
    }

    /// Pasted on a cue with fewer outputs or more, the levels are fitted to those it has.
    #[test]
    fn pasted_levels_are_fitted_to_the_cues_own_outputs() {
        let from = audio();
        let own = |outputs: usize| {
            let mut own = Levels {
                outputs: Vec::new(),
                ..audio()
            };
            let level = Level {
                db: Some(-30.0),
                mute: false,
            };
            own.outputs.resize(outputs, level);
            own
        };
        assert!(from.outputs.len() > 1, "{from:?}");
        let few = from.fitted_to(&own(1));
        assert_eq!(few.outputs, from.outputs[..1]);
        assert_eq!(few.gangs, [vec![0]]);
        let more = from.fitted_to(&own(6));
        assert_eq!(more.outputs[..from.outputs.len()], from.outputs[..]);
        assert_eq!(more.outputs[5].db, Some(-30.0));
        assert_eq!((more.main, &more.crosses), (from.main, &from.crosses));
    }
}
