// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue numbers (ED-08): the next auto number, `SetCueNumbers` and `Renumber`. Same rules as
//! every command (see `command.rs`).

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use crate::cue::Cue;
use crate::model::{CueId, Workspace};
use crate::tree::{find_path, walk_mut};
use crate::validate::{MAX_AUTO_NUMBER, visit};

use super::structure::Taken;
use super::{Command, CommandError, Inverse, NumberAssignment, Position, no_change};

/// Largest cue number auto-numbering reads from existing cues; larger ones are ignored.
const NUMBERING_LIMIT: f64 = 1e12;

// ---------------------------------------------------------------------------------------------
// Numbers

/// The number a cue created at `at` gets (ED-08; QLab 5, checked against the app): the numeric
/// cue before the insertion point (none counts as 0) plus the first step of [`steps`] that stays
/// below the numeric cue after it, repeated while the result is used anywhere in the workspace.
/// `None`: no step fits (the next number is not above the one before, or the gap is under
/// [`SMALLEST_STEP`]), so the cue gets no number.
pub fn next_auto_number(ws: &Workspace, at: &Position) -> Result<Option<String>, CommandError> {
    next_number(ws, at, &Taken::of(ws))
}

/// [`next_auto_number`] with the numbers the workspace's cues hold in `taken`.
pub(super) fn next_number(
    ws: &Workspace,
    at: &Position,
    taken: &Taken,
) -> Result<Option<String>, CommandError> {
    let (before, after) = neighbours(ws, at);
    next_number_between(ws, before, after, taken)
}

/// [`next_number`] for a place whose numeric neighbours are `before` and `after` (as
/// [`neighbours`] gives them).
pub(super) fn next_number_between(
    ws: &Workspace,
    before: Option<f64>,
    after: Option<f64>,
    taken: &Taken,
) -> Result<Option<String>, CommandError> {
    let increment = ws.settings.auto_number_increment;
    check_increment(increment)?;
    let before = before.unwrap_or(0.0);
    let after = after.map(round);
    let fits = |step: f64| after.is_none_or(|a| round(before + step) < a);
    let Some(step) = steps(increment).find(|&step| fits(step)) else {
        return Ok(None);
    };
    // Each pass steps over one distinct used number, so this many passes always find a free one.
    let mut next = before;
    for _ in 0..=taken.numbers() {
        next = round(next + step);
        let text = format_number(next);
        if !taken.number_used(&text) {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

/// The smallest step auto-numbering takes, so the numbers it makes have at most three decimals.
const SMALLEST_STEP: f64 = 0.001;

/// The steps to try, largest first: the increment, then 5 and 1 times each power of ten below it
/// (increment 1: 1, 0.5, 0.1, 0.05, 0.01, 0.005, 0.001; increment 5: 5, 1, 0.5, ...).
fn steps(increment: f64) -> impl Iterator<Item = f64> {
    let limit = round(increment);
    std::iter::once(increment).chain(SMALLER_STEPS.into_iter().filter(move |&s| s < limit))
}

/// 5 and 1 times each power of ten from 10^12 down to [`SMALLEST_STEP`], largest first, as
/// written (each the double nearest its decimal value, which [`round`] leaves as it is). A table,
/// not worked out per cue: a drop of many files numbers each of them.
const SMALLER_STEPS: [f64; 32] = [
    5e12,
    1e12,
    5e11,
    1e11,
    5e10,
    1e10,
    5e9,
    1e9,
    5e8,
    1e8,
    5e7,
    1e7,
    5e6,
    1e6,
    5e5,
    1e5,
    5e4,
    1e4,
    5e3,
    1e3,
    500.0,
    100.0,
    50.0,
    10.0,
    5.0,
    1.0,
    0.5,
    0.1,
    0.05,
    0.01,
    0.005,
    SMALLEST_STEP,
];

/// A value without float noise, to the nine decimals `format_number` keeps.
fn round(value: f64) -> f64 {
    // Going through the decimal text gives the double nearest the nine-decimal value; scaling by
    // 1e9 and back leaves noise once the value passes about two million.
    format!("{value:.9}").parse().unwrap_or(value)
}

fn numeric(number: &str) -> Option<f64> {
    number
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && (0.0..=NUMBERING_LIMIT).contains(value))
}

/// The numeric numbers of the nearest numbered cue before and after where a cue made at `at`
/// would sit, in the order the list shows its cues (groups before their children).
///
/// Read outwards from the place, so it costs the distance to the nearest numbered cues, not the
/// size of the list: a drop of many files numbers each of them.
pub(super) fn neighbours(ws: &Workspace, at: &Position) -> (Option<f64>, Option<f64>) {
    let Some((list_index, list)) = ws
        .cue_lists
        .iter()
        .enumerate()
        .find(|(_, l)| l.id == at.list)
    else {
        return (None, None);
    };
    // Each level from the top: the cues there and the index of the next level's group in them;
    // the last level is the container and the index the cue would take.
    let mut levels: Vec<(&[Cue], usize)> = Vec::new();
    let mut cues: &[Cue] = &list.cues;
    if let Some(parent) = at.parent {
        let Some(path) = find_path(ws, parent).filter(|p| p.list == list_index) else {
            return (None, None);
        };
        for &i in &path.indices {
            let Some(group) = cues.get(i) else {
                return (None, None);
            };
            levels.push((cues, i));
            cues = group.children();
        }
    }
    levels.push((cues, at.index.min(cues.len())));
    let inner = levels.len() - 1;
    // Before: the container's cues before the place, then each enclosing group and the cues
    // before it, innermost first, each read from its end.
    let before = levels.iter().enumerate().rev().find_map(|(k, &(cues, i))| {
        let group = (k < inner).then(|| cues.get(i)).flatten();
        group
            .and_then(value)
            .or_else(|| cues.get(..i).and_then(last_numbered))
    });
    // After: the container's cues from the place on, then the cues after each enclosing group.
    let after = levels.iter().enumerate().rev().find_map(|(k, &(cues, i))| {
        let from = if k < inner { i + 1 } else { i };
        cues.get(from..).and_then(first_numbered)
    });
    (before, after)
}

fn value(cue: &Cue) -> Option<f64> {
    cue.number.as_deref().and_then(numeric)
}

/// The number of the first numbered cue among `cues`, in the order the list shows them.
fn first_numbered(cues: &[Cue]) -> Option<f64> {
    cues.iter()
        .find_map(|c| value(c).or_else(|| first_numbered(c.children())))
}

/// The number of the last numbered cue among `cues`, in the order the list shows them.
pub(super) fn last_numbered(cues: &[Cue]) -> Option<f64> {
    cues.iter()
        .rev()
        .find_map(|c| last_numbered(c.children()).or_else(|| value(c)))
}

fn check_numbering(start: f64, increment: f64) -> Result<(), CommandError> {
    if !(start.is_finite() && (0.0..=MAX_AUTO_NUMBER).contains(&start)) {
        return Err(CommandError::InvalidNumbering(
            "start must be between 0 and the maximum",
        ));
    }
    check_increment(increment)
}

fn check_increment(increment: f64) -> Result<(), CommandError> {
    if !(increment.is_finite() && increment > 0.0 && increment <= MAX_AUTO_NUMBER) {
        return Err(CommandError::InvalidNumbering(
            "increment must be above 0 and at most the maximum",
        ));
    }
    Ok(())
}

/// Plain decimal text without float noise: 3 → "3", 0.1 + 0.2 → "0.3".
fn format_number(value: f64) -> String {
    // Adding 0.0 turns −0.0 into 0.0.
    let text = format!("{:.9}", value + 0.0);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        return "0".to_string();
    }
    text.to_string()
}

/// Longest prefix or suffix of a renumber, in characters.
pub const MAX_NUMBER_AFFIX: usize = 64;

pub(super) fn renumber(
    ws: &mut Workspace,
    ids: &[CueId],
    start: f64,
    increment: f64,
    prefix: &str,
    suffix: &str,
) -> Result<Inverse, CommandError> {
    check_numbering(start, increment)?;
    if prefix.chars().count() > MAX_NUMBER_AFFIX || suffix.chars().count() > MAX_NUMBER_AFFIX {
        return Err(CommandError::InvalidNumbering(
            "prefix or suffix is too long",
        ));
    }
    let wanted: HashSet<CueId> = ids.iter().copied().collect();
    let mut selected = Vec::new();
    let mut used: HashSet<&str> = HashSet::new();
    let mut found = HashSet::new();
    for list in &ws.cue_lists {
        visit(&list.cues, &mut |cue| {
            if wanted.contains(&cue.id) {
                if found.insert(cue.id) {
                    selected.push(cue.id);
                }
            } else if let Some(number) = &cue.number {
                used.insert(number.as_str());
            }
        });
    }
    if let Some(&missing) = ids.iter().find(|id| !found.contains(id)) {
        return Err(CommandError::CueNotFound(missing));
    }
    // Each skip steps over one distinct used number, so this many tries always suffice;
    // an increment too small to tell two numbers apart runs out and is refused below.
    let mut tries = used.len() + selected.len() + 1;
    let mut step = 0.0_f64;
    let mut numbers = Vec::with_capacity(selected.len());
    let mut taken = HashSet::new();
    for id in selected {
        let number = loop {
            if tries == 0 {
                return Err(CommandError::InvalidNumbering(
                    "no free number at this increment",
                ));
            }
            tries -= 1;
            let text = format!(
                "{prefix}{}{suffix}",
                format_number(start + step * increment)
            );
            step += 1.0;
            if !used.contains(text.as_str()) && taken.insert(text.clone()) {
                break text;
            }
        };
        numbers.push(NumberAssignment {
            id,
            number: Some(number),
        });
    }
    set_numbers(ws, numbers)
}

pub(super) fn set_numbers(
    ws: &mut Workspace,
    assignments: Vec<NumberAssignment>,
) -> Result<Inverse, CommandError> {
    let mut wanted: HashMap<CueId, Option<String>> = HashMap::new();
    for NumberAssignment { id, number } in assignments {
        if number.as_deref() == Some("") {
            return Err(CommandError::EmptyNumber(id));
        }
        if wanted.insert(id, number).is_some() {
            return Err(CommandError::DuplicateAssignment(id));
        }
    }

    let mut seen: HashMap<String, CueId> = HashMap::new();
    let mut found = HashSet::new();
    let mut old = Vec::new();
    let mut problem = None;
    for list in &ws.cue_lists {
        visit(&list.cues, &mut |cue| {
            let number = match wanted.get(&cue.id) {
                Some(new) => {
                    found.insert(cue.id);
                    old.push(NumberAssignment {
                        id: cue.id,
                        number: cue.number.clone(),
                    });
                    new
                }
                None => &cue.number,
            };
            if let Some(number) = number
                && problem.is_none()
            {
                match seen.entry(number.clone()) {
                    Entry::Occupied(first) => {
                        problem = Some(CommandError::DuplicateNumber {
                            number: number.clone(),
                            used_by: *first.get(),
                        });
                    }
                    Entry::Vacant(slot) => {
                        slot.insert(cue.id);
                    }
                }
            }
        });
    }
    if let Some(missing) = wanted.keys().find(|id| !found.contains(id)) {
        return Err(CommandError::CueNotFound(*missing));
    }
    if let Some(error) = problem {
        return Err(error);
    }

    if old.iter().all(|o| wanted.get(&o.id) == Some(&o.number)) {
        return Ok(no_change());
    }
    for list in &mut ws.cue_lists {
        walk_mut(&mut list.cues, &mut |cue| {
            if let Some(number) = wanted.get(&cue.id) {
                cue.number.clone_from(number);
            }
        });
    }
    Ok(Command::SetCueNumbers { numbers: old })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table holds the steps a power of ten divided down from 10^12 gives once its float
    /// noise is taken off, and the increment always comes first.
    #[test]
    fn the_step_table_is_each_power_of_ten_without_noise() {
        let mut worked_out = Vec::new();
        let mut power = 1e12;
        while power >= SMALLEST_STEP {
            for step in [5.0 * power, power] {
                if round(step) >= SMALLEST_STEP {
                    worked_out.push(round(step));
                }
            }
            power /= 10.0;
        }
        assert_eq!(worked_out, SMALLER_STEPS);
        assert!(SMALLER_STEPS.iter().all(|&s| round(s) == s));
        let five: Vec<f64> = steps(5.0).take(4).collect();
        assert_eq!(five, [5.0, 1.0, 0.5, 0.1]);
        let quarter: Vec<f64> = steps(0.25).take(3).collect();
        assert_eq!(quarter, [0.25, 0.1, 0.05]);
    }
}
