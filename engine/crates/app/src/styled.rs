// SPDX-License-Identifier: GPL-3.0-or-later

//! Text with styled parts as it is edited: a cue's notes or a Text cue's words with their
//! [`TextRun`]s, which every insertion, deletion and restyling moves as the edit it is. The parts
//! are never worked out by comparing the text before and after: where characters repeat a
//! comparison cannot say which one went, and the wrong part would lose its style.
//!
//! One operation does it all, [`Words::splice`]: a stretch goes and another takes its place.
//! Undo is the same operation the other way round.

use std::any::TypeId;
use std::ops::Range;

use eframe::egui::{TextBuffer, text::CharIndex};
use openlab_core::{MAX_FONT_SIZE, MAX_TEXT_RUNS, MIN_FONT_SIZE, TextRun};

/// Most steps an [`Edited`] keeps to undo, and the most text in them, in bytes.
const MOST_STEPS: usize = 200;
const MOST_KEPT: usize = 4 << 20;

/// A text and its styled parts, in order, counted in UTF-16 units from its start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub text: String,
    pub runs: Vec<TextRun>,
}

/// `run`'s style with no place: how a style is handed about.
pub fn style_of(run: &TextRun) -> TextRun {
    TextRun {
        start: 0,
        length: 0,
        ..run.clone()
    }
}

fn is_plain(run: &TextRun) -> bool {
    style_of(run) == TextRun::default()
}

fn alike(a: &TextRun, b: &TextRun) -> bool {
    a.bold == b.bold
        && a.italic == b.italic
        && a.underline == b.underline
        && a.font == b.font
        && a.font_size == b.font_size
        && a.colour == b.colour
        && a.background == b.background
}

fn end(run: &TextRun) -> u32 {
    run.start.saturating_add(run.length)
}

fn units(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// Puts `run` after those in `out`, as part of the last where it goes on from it in its style.
fn push(out: &mut Vec<TextRun>, run: TextRun) {
    if run.length == 0 {
        return;
    }
    match out.last_mut() {
        Some(last) if end(last) == run.start && alike(last, &run) => {
            last.length = last.length.saturating_add(run.length);
        }
        _ => out.push(run),
    }
}

/// The part of `run` in `from..to`, its place moved by `by`.
fn part(run: &TextRun, from: u32, to: u32, by: i64) -> Option<TextRun> {
    let (from, to) = (run.start.max(from), end(run).min(to));
    if from >= to {
        return None;
    }
    Some(TextRun {
        start: u32::try_from(i64::from(from) + by).ok()?,
        length: to - from,
        ..run.clone()
    })
}

impl Words {
    pub fn new(text: impl Into<String>, runs: &[TextRun]) -> Self {
        Self {
            text: text.into(),
            runs: runs.to_vec(),
        }
    }

    pub fn units(&self) -> u32 {
        units(&self.text)
    }

    /// Where character `at` starts: in bytes and in units. Past the end, the end.
    fn place(&self, at: usize) -> (usize, u32) {
        let mut unit = 0_u32;
        for (n, (byte, c)) in self.text.char_indices().enumerate() {
            if n == at {
                return (byte, unit);
            }
            unit += if c.len_utf16() == 2 { 2 } else { 1 };
        }
        (self.text.len(), unit)
    }

    pub fn unit_of(&self, char: usize) -> u32 {
        self.place(char).1
    }

    /// The byte and the character at `unit`; one inside a character is where it starts.
    fn at_unit(&self, unit: u32) -> (usize, usize) {
        let mut at = 0_u32;
        for (n, (byte, c)) in self.text.char_indices().enumerate() {
            let next = at + if c.len_utf16() == 2 { 2 } else { 1 };
            if next > unit {
                return (byte, n);
            }
            at = next;
        }
        (self.text.len(), self.text.chars().count())
    }

    pub fn char_of(&self, unit: u32) -> usize {
        self.at_unit(unit).1
    }

    /// The parts with `from..to` gone and `put` (`length` units long) in its place, and the parts
    /// that went, counted from `from`. The parts outside keep their style and their characters.
    fn spliced(&self, from: u32, to: u32, put: &[TextRun], length: u32) -> [Vec<TextRun>; 2] {
        let mut runs = Vec::with_capacity(self.runs.len() + put.len() + 1);
        let mut gone = Vec::new();
        for run in &self.runs {
            if let Some(run) = part(run, 0, from, 0) {
                runs.push(run);
            }
            if let Some(run) = part(run, from, to, -i64::from(from)) {
                gone.push(run);
            }
        }
        for run in put {
            if let Some(run) = part(run, 0, length, i64::from(from)) {
                push(&mut runs, run);
            }
        }
        let by = i64::from(from) + i64::from(length) - i64::from(to);
        let mut seam = true;
        for run in &self.runs {
            if let Some(run) = part(run, to, u32::MAX, by) {
                // Only the first can go on from what is before the edit; the rest stay as they are.
                if std::mem::take(&mut seam) {
                    push(&mut runs, run);
                } else {
                    runs.push(run);
                }
            }
        }
        [runs, gone]
    }

    /// Puts `put` where the units `from..to` are and gives what was there. Bounds past the text or
    /// inside a character are drawn in. With more parts than a text holds nothing is done.
    pub fn splice(&mut self, from: u32, to: u32, put: Self) -> Result<Self, Self> {
        let (first, _) = self.at_unit(from);
        let (last, _) = self.at_unit(to.max(from));
        let from = units(self.text.get(..first).unwrap_or_default());
        let to = from + units(self.text.get(first..last).unwrap_or_default());
        let [runs, gone] = self.spliced(from, to, &put.runs, put.units());
        if runs.len() > MAX_TEXT_RUNS.max(self.runs.len()) {
            return Err(put);
        }
        let text = self.text.get(first..last).unwrap_or_default().to_owned();
        self.text.replace_range(first..last, &put.text);
        self.runs = runs;
        Ok(Self { text, runs: gone })
    }

    /// A copy of the units `from..to`.
    pub fn piece(&self, from: u32, to: u32) -> Self {
        let ((first, _), (last, _)) = (self.at_unit(from), self.at_unit(to.max(from)));
        let runs = self.runs.iter();
        Self {
            text: self.text.get(first..last).unwrap_or_default().to_owned(),
            runs: runs
                .filter_map(|r| part(r, from, to, -i64::from(from)))
                .collect(),
        }
    }

    /// The style of the character that starts at `unit`.
    pub fn style_at(&self, unit: u32) -> TextRun {
        let mut runs = self.runs.iter();
        runs.find(|r| r.start <= unit && unit < end(r))
            .map(style_of)
            .unwrap_or_default()
    }

    /// The style of what is typed at `unit`: that of the character before it, or of the first.
    pub fn style_for(&self, unit: u32) -> TextRun {
        self.style_at(unit.saturating_sub(1))
    }

    /// The stretches of one style in `from..to`, those of the text's own style too.
    pub fn stretches(&self, from: u32, to: u32) -> Vec<TextRun> {
        let mut out = Vec::new();
        let mut at = from;
        let plain = |from: u32, to: u32| TextRun {
            start: from,
            length: to - from,
            ..TextRun::default()
        };
        for run in &self.runs {
            let Some(run) = part(run, at, to, 0) else {
                continue;
            };
            if run.start > at {
                out.push(plain(at, run.start));
            }
            at = end(&run);
            out.push(run);
        }
        if to > at {
            out.push(plain(at, to));
        }
        out
    }

    /// The text as `text` with the parts kept where it was not changed, for an edit known only by
    /// its outcome (a screen reader sets a field's whole text): what differs is taken to be one
    /// stretch, and what is put in takes the style of what is before it.
    pub fn retyped(&self, text: &str) -> Self {
        let same = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| {
            a.zip(b)
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a)
                .collect::<Vec<_>>()
        };
        let head: usize = same(&mut self.text.chars(), &mut text.chars())
            .iter()
            .map(|c| c.len_utf8())
            .sum();
        let (old, new) = (
            self.text.get(head..).unwrap_or_default(),
            text.get(head..).unwrap_or_default(),
        );
        let tail: usize = same(&mut old.chars().rev(), &mut new.chars().rev())
            .iter()
            .map(|c| c.len_utf8())
            .sum();
        let from = units(self.text.get(..head).unwrap_or_default());
        let went = units(old.get(..old.len() - tail).unwrap_or_default());
        let put = new.get(..new.len() - tail).unwrap_or_default();
        let put = Self::typed(put, &self.style_for(from));
        let mut out = self.clone();
        // Replacing a stretch by one of a style beside it never makes more parts than the cap.
        if out.splice(from, from + went, put).is_err() {
            text.clone_into(&mut out.text);
            out.runs.clear();
        }
        out
    }

    /// `text`, all of it in `style`.
    pub fn typed(text: &str, style: &TextRun) -> Self {
        let length = units(text);
        let runs = if length == 0 || is_plain(style) {
            Vec::new()
        } else {
            vec![TextRun {
                start: 0,
                length,
                ..style.clone()
            }]
        };
        Self {
            text: text.to_owned(),
            runs,
        }
    }
}

/// The style of a text as a whole, which a part's differs from: a Text cue's own, or the notes'
/// (the system's font, at its size, in the look's colour: none has a value to store).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Base {
    pub font: Option<String>,
    pub size: f64,
    pub colour: Option<String>,
    pub background: Option<String>,
}

/// The size notes are stored at: a stored size is in points of it.
pub const NOTES_SIZE: f64 = 13.0;

impl Base {
    pub fn notes() -> Self {
        Self {
            size: NOTES_SIZE,
            ..Self::default()
        }
    }

    pub fn of(style: &openlab_core::TextStyle) -> Self {
        Self {
            font: Some(style.font.clone()),
            size: style.font_size,
            colour: Some(style.text_colour.clone()),
            background: style.background.clone(),
        }
    }

    /// The style with what it leaves to the text's own filled in.
    pub fn full(&self, style: &TextRun) -> TextRun {
        let or = |a: &Option<String>, b: &Option<String>| a.clone().or_else(|| b.clone());
        TextRun {
            font: or(&style.font, &self.font),
            font_size: style.font_size.or(Some(self.size)),
            colour: or(&style.colour, &self.colour),
            background: or(&style.background, &self.background),
            ..style.clone()
        }
    }

    /// The style as it is stored: only what differs from the text's own.
    pub fn stored(&self, style: &TextRun) -> TextRun {
        let differs = |a: &Option<String>, b: &Option<String>| {
            a.clone()
                .filter(|a| b.as_ref().is_none_or(|b| !a.eq_ignore_ascii_case(b)))
        };
        let size = style
            .font_size
            .map(|s| ((s * 100.0).round() / 100.0).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE));
        TextRun {
            font: style.font.clone().filter(|f| self.font.as_ref() != Some(f)),
            font_size: size.filter(|s| (s - self.size).abs() >= 0.005),
            colour: differs(&style.colour, &self.colour),
            background: differs(&style.background, &self.background),
            ..style.clone()
        }
    }

    /// `words` of a text of this base as they are in one of the base `to`.
    pub fn moved(&self, words: &Words, to: &Self) -> Words {
        if self == to {
            return words.clone();
        }
        let mut runs = Vec::new();
        for stretch in words.stretches(0, words.units()) {
            let stored = to.stored(&self.full(&stretch));
            if !is_plain(&stored) {
                push(&mut runs, stored);
            }
        }
        Words {
            text: words.text.clone(),
            runs,
        }
    }
}

/// What a step was, which says what joins it.
#[derive(Clone, Debug, PartialEq)]
enum Made {
    /// Typing: what is typed next right after it joins.
    Typed,
    Deleted,
    /// Text put in at once.
    Pasted,
    /// Styles, under a name for the steps of one drag of a control.
    Styled(Option<&'static str>),
}

/// An edit that can be undone: the `length` units at `at` go and `was` comes back.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    at: u32,
    length: u32,
    was: Words,
    made: Made,
}

/// [`Words`] being edited: the style of what is typed next, and the edits made, to undo.
#[derive(Clone, Debug, Default)]
pub struct Edited {
    words: Words,
    /// The style chosen for what is typed at this unit, until the caret goes elsewhere.
    next: Option<(u32, TextRun)>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The last step still takes typing.
    open: bool,
    /// Text about to be pasted that was copied with its style, and that style.
    pub paste: Option<Words>,
    /// The next edit replaces the whole text at once; what it was, once it has gone.
    whole: bool,
    wiped: Option<Words>,
    /// A style was not put on: the text has as many parts as one can hold.
    full: bool,
}

/// Two are the same where their text and styles are: how each came to be is no matter.
impl PartialEq for Edited {
    fn eq(&self, other: &Self) -> bool {
        self.words == other.words
    }
}

impl From<Words> for Edited {
    fn from(words: Words) -> Self {
        Self {
            words,
            ..Self::default()
        }
    }
}

impl Edited {
    pub fn words(&self) -> &Words {
        &self.words
    }

    /// Whether something was refused for want of room for another part, told once.
    pub fn take_full(&mut self) -> bool {
        std::mem::take(&mut self.full)
    }

    /// The caret, or the selection, in characters, after the field has taken its input: the style
    /// chosen for what is typed next goes with the caret's place.
    pub fn caret(&mut self, at: Range<usize>) {
        let unit = self.words.unit_of(at.end);
        if self.next.as_ref().is_some_and(|(next, _)| *next != unit) {
            self.next = None;
        }
        let end = self.undo.last().map(|s| s.at.saturating_add(s.length));
        if at.start != at.end || end != Some(unit) {
            self.open = false;
        }
    }

    /// The style at the caret or of the first character selected.
    pub fn style(&self, at: &Range<usize>) -> TextRun {
        let unit = self.words.unit_of(at.start);
        if at.start < at.end {
            return self.words.style_at(unit);
        }
        match &self.next {
            Some((next, style)) if *next == unit => style.clone(),
            _ => self.words.style_for(unit),
        }
    }

    /// Makes `edit` to the style of the characters selected, or of what is typed next with none:
    /// each stretch's whole style, `base`'s where it has none of its own. `join`: the edits of
    /// one name in a row are one step. Whether the text changed.
    pub fn restyle(
        &mut self,
        at: &Range<usize>,
        base: &Base,
        join: Option<&'static str>,
        edit: impl Fn(&mut TextRun),
    ) -> bool {
        let make = |stretch: &TextRun| {
            let before = base.full(stretch);
            let mut after = before.clone();
            edit(&mut after);
            if after == before {
                stretch.clone()
            } else {
                base.stored(&after)
            }
        };
        let (from, to) = (self.words.unit_of(at.start), self.words.unit_of(at.end));
        if from >= to {
            let style = self.style(at);
            self.next = Some((from, make(&style)));
            return false;
        }
        let mut put = self.words.piece(from, to);
        let mut runs = Vec::new();
        for stretch in put.stretches(0, to - from) {
            let styled = make(&stretch);
            if !is_plain(&styled) {
                push(&mut runs, styled);
            }
        }
        if runs == put.runs {
            return false;
        }
        put.runs = runs;
        self.edit(from, to, put, Made::Styled(join))
    }

    fn edit(&mut self, from: u32, to: u32, put: Words, made: Made) -> bool {
        let length = put.units();
        let Ok(was) = self.words.splice(from, to, put) else {
            self.full = true;
            return false;
        };
        self.redo.clear();
        let step = Step {
            at: from,
            length,
            was,
            made,
        };
        if let Some(step) = self.join(step) {
            self.undo.push(step);
        }
        self.open = true;
        let mut kept = 0;
        let mut steps = self.undo.iter().rev();
        let keep = steps
            .position(|s| {
                kept += s.was.text.len() + s.was.runs.len() * size_of::<TextRun>();
                kept > MOST_KEPT
            })
            .unwrap_or(self.undo.len())
            .clamp(1, MOST_STEPS);
        self.undo.drain(..self.undo.len().saturating_sub(keep));
        true
    }

    /// Makes `step` part of the last one where the two are one to the operator; else gives it back.
    fn join(&mut self, step: Step) -> Option<Step> {
        let open = self.open;
        let Some(last) = self.undo.last_mut() else {
            return Some(step);
        };
        match (&last.made, &step.made) {
            (Made::Styled(Some(a)), Made::Styled(Some(b)))
                if a == b && (last.at, last.length) == (step.at, step.length) => {}
            // Typed right after what was typed, or in the place of what was deleted.
            (Made::Typed | Made::Deleted, Made::Typed)
                if open && step.was.text.is_empty() && step.at == last.at + last.length =>
            {
                last.length += step.length;
                last.made = Made::Typed;
            }
            // One Backspace after another.
            (Made::Deleted, Made::Deleted)
                if open && last.length == 0 && step.at + step.was.units() == last.at =>
            {
                let mut was = step.was;
                let at = was.units();
                if was.splice(at, at, last.was.clone()).is_err() {
                    return Some(Step { was, ..step });
                }
                last.was = was;
                last.at = step.at;
            }
            // One Delete after another.
            (Made::Deleted, Made::Deleted) if open && last.length == 0 && step.at == last.at => {
                let end = last.was.units();
                if last.was.splice(end, end, step.was.clone()).is_err() {
                    return Some(step);
                }
            }
            _ => return Some(step),
        }
        None
    }

    /// Takes the last step back, or makes the one taken back again; where it was, in characters
    /// (a style's characters, or the caret after the text), or none.
    pub fn step(&mut self, back: bool) -> Option<Range<usize>> {
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let step = from.pop()?;
        let length = step.was.units();
        let was = self
            .words
            .splice(step.at, step.at.saturating_add(step.length), step.was)
            .ok()?;
        let styled = matches!(step.made, Made::Styled(_));
        to.push(Step {
            at: step.at,
            length,
            was,
            made: step.made,
        });
        self.open = false;
        self.next = None;
        let end = self.words.char_of(step.at.saturating_add(length));
        let start = self.words.char_of(step.at);
        Some(if styled { start..end } else { end..end })
    }

    /// The next edit sets the whole text, as a screen reader does: what stays keeps its style.
    pub fn expect_whole(&mut self) {
        self.whole = true;
    }

    /// The field has taken its input.
    pub fn settle(&mut self) {
        if let Some(was) = self.wiped.take() {
            self.set_whole(was, "");
        }
        self.whole = false;
        self.paste = None;
    }

    fn set_whole(&mut self, was: Words, text: &str) {
        let put = was.retyped(text);
        let all = was.units();
        self.words = was;
        self.edit(0, all, put, Made::Pasted);
    }
}

impl TextBuffer for Edited {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        &self.words.text
    }

    fn insert_text(&mut self, text: &str, at: CharIndex) -> usize {
        let chars = text.chars().count();
        if let Some(was) = self.wiped.take() {
            self.set_whole(was, text);
            return chars;
        }
        if text.is_empty() {
            return 0;
        }
        let unit = self.words.unit_of(at.0);
        let style = self.style(&(at.0..at.0));
        let copied = self.paste.take().filter(|p| p.text == text);
        let made = if copied.is_some() || chars > 1 {
            Made::Pasted
        } else {
            Made::Typed
        };
        let styled = copied.is_some();
        let put = copied.unwrap_or_else(|| Words::typed(text, &style));
        if !self.edit(unit, unit, put, made.clone()) {
            // No room for another part: in the style of the characters it is put among. Typing is
            // never lost, and only a style that was asked for is worth telling of.
            self.full &= styled || self.next.is_some();
            let mut runs = self.words.runs.iter();
            let around = runs.find(|r| r.start < unit && unit < end(r));
            let put = Words::typed(text, &around.map(style_of).unwrap_or_default());
            self.edit(unit, unit, put, made);
        }
        self.next = None;
        chars
    }

    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        let (from, to) = (
            self.words.unit_of(range.start.0),
            self.words.unit_of(range.end.0),
        );
        if self.whole && from == 0 && to == self.words.units() {
            self.wiped = Some(std::mem::take(&mut self.words));
            return;
        }
        if from >= to {
            return;
        }
        // What is typed in its place has the style of what went.
        let style = self.words.style_at(from);
        self.edit(from, to, Words::default(), Made::Deleted);
        self.next = Some((from, style));
    }

    fn type_id(&self) -> TypeId {
        TypeId::of::<Self>()
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests {
    use super::*;
    use openlab_core::repair_runs;

    fn run(start: u32, length: u32, colour: &str) -> TextRun {
        TextRun {
            start,
            length,
            colour: Some(colour.to_owned()),
            ..TextRun::default()
        }
    }

    /// The style of each character, the way the parts are checked: nothing can be wrong in it.
    fn each(words: &Words) -> Vec<(char, TextRun)> {
        let mut unit = 0;
        words
            .text
            .chars()
            .map(|c| {
                let style = words.style_at(unit);
                unit += u32::try_from(c.len_utf16()).unwrap();
                (c, style)
            })
            .collect()
    }

    fn put(e: &mut Edited, text: &str, at: usize) {
        e.insert_text(text, CharIndex(at));
        e.caret(at + text.chars().count()..at + text.chars().count());
    }

    fn cut(e: &mut Edited, range: Range<usize>) {
        e.delete_char_range(CharIndex(range.start)..CharIndex(range.end));
        e.caret(range.start..range.start);
    }

    #[test]
    fn deleting_one_of_repeated_characters_keeps_the_style_of_the_others() {
        // The last of three is red. Comparing "aaa" with "aa" cannot say which went.
        let mut e = Edited::from(Words::new("aaa", &[run(2, 1, "#ff0000")]));
        cut(&mut e, 1..2);
        assert_eq!(*e.words(), Words::new("aa", &[run(1, 1, "#ff0000")]));
    }

    #[test]
    fn typing_goes_on_in_the_style_of_the_character_before() {
        let red = run(4, 3, "#ff0000");
        let mut e = Edited::from(Words::new("one TWO three", &[red]));
        put(&mut e, "!", 7);
        assert_eq!(e.words().runs, [run(4, 4, "#ff0000")], "right after it");
        put(&mut e, "x", 4);
        assert_eq!(e.words().runs, [run(5, 4, "#ff0000")], "right before it");
        // At the very start, that of the first character.
        let mut e = Edited::from(Words::new("ab", &[run(0, 1, "#ff0000")]));
        put(&mut e, "x", 0);
        assert_eq!(e.words().runs, [run(0, 2, "#ff0000")]);
        // Over a selection, that of what it replaces.
        let mut e = Edited::from(Words::new("ab c", &[run(1, 1, "#ff0000")]));
        cut(&mut e, 1..2);
        put(&mut e, "x", 1);
        assert_eq!(*e.words(), Words::new("ax c", &[run(1, 1, "#ff0000")]));
    }

    #[test]
    fn a_style_chosen_with_nothing_selected_is_that_of_what_is_typed_next_there() {
        let base = Base::notes();
        let mut e = Edited::from(Words::new("ab", &[]));
        assert!(!e.restyle(&(1..1), &base, None, |s| s.bold = true));
        assert!(e.style(&(1..1)).bold);
        put(&mut e, "x", 1);
        put(&mut e, "y", 2);
        assert_eq!(e.words().runs.len(), 1);
        assert_eq!(
            (e.words().runs[0].start, e.words().runs[0].length),
            (1, 2),
            "both"
        );
        // It is forgotten once the caret has been elsewhere.
        e.restyle(&(4..4), &base, None, |s| s.italic = true);
        e.caret(0..0);
        e.caret(4..4);
        assert!(!e.style(&(4..4)).italic);
    }

    #[test]
    fn undo_takes_back_words_and_styles_together() {
        let base = Base::notes();
        let first = Words::new("one TWO", &[run(4, 3, "#ff0000")]);
        let mut e = Edited::from(first.clone());
        put(&mut e, "a", 7);
        put(&mut e, "b", 8);
        let typed = e.words().clone();
        assert!(e.restyle(&(0..3), &base, None, |s| s.bold = true));
        let bold = e.words().clone();
        assert_eq!(e.step(true), Some(0..3));
        assert_eq!(*e.words(), typed);
        assert_eq!(e.step(true), Some(7..7), "typing is one step");
        assert_eq!(*e.words(), first);
        assert_eq!(e.step(true), None);
        e.step(false);
        e.step(false);
        assert_eq!(*e.words(), bold);
        // The steps of one drag are one.
        for colour in ["#000001", "#000002", "#000003"] {
            let colour = Some(colour.to_owned());
            e.restyle(&(0..2), &base, Some("colour"), |s| {
                s.colour.clone_from(&colour)
            });
        }
        e.step(true);
        assert_eq!(*e.words(), bold);
    }

    #[test]
    fn a_text_with_every_part_it_can_hold_still_takes_typing() {
        let text = "ab".repeat(MAX_TEXT_RUNS);
        let runs: Vec<_> = (0..u32::try_from(MAX_TEXT_RUNS).unwrap())
            .map(|i| run(i * 2, 1, "#ff0000"))
            .collect();
        let mut e = Edited::from(Words::new(text, &runs));
        let base = Base::notes();
        assert!(!e.restyle(&(1..2), &base, None, |s| s.bold = true));
        assert!(e.take_full());
        assert_eq!(e.words().runs, runs, "nothing else changed");
        e.restyle(&(1..1), &base, None, |s| s.bold = true);
        put(&mut e, "x", 1);
        assert_eq!(e.words().text.get(..3), Some("axb"));
        assert!(e.words().runs.len() <= MAX_TEXT_RUNS);
    }

    #[test]
    fn a_whole_text_set_at_once_keeps_the_styles_of_what_stays() {
        let mut e = Edited::from(Words::new("one TWO three", &[run(4, 3, "#ff0000")]));
        e.expect_whole();
        e.delete_char_range(CharIndex(0)..CharIndex(13));
        e.insert_text("one TWO four", CharIndex(0));
        e.settle();
        let new = Words::new("one TWO four", &[run(4, 3, "#ff0000")]);
        assert_eq!(*e.words(), new);
        e.expect_whole();
        e.delete_char_range(CharIndex(0)..CharIndex(12));
        e.settle();
        assert_eq!(*e.words(), Words::default());
    }

    #[test]
    fn a_style_moves_between_texts_as_it_looks() {
        let cue = Base {
            font: Some("Helvetica-Bold".into()),
            size: 72.0,
            colour: Some("#ffffff".into()),
            background: None,
        };
        let from = Words::new("ab", &[run(1, 1, "#ff0000")]);
        let there = cue.moved(&from, &Base::notes());
        assert_eq!(
            there.runs.len(),
            2,
            "what was the cue's own is its own there"
        );
        assert_eq!(there.runs[0].font_size, Some(72.0));
        assert_eq!(Base::notes().moved(&there, &cue), from, "and back");
    }

    /// Against a list of characters with a style each: any edits, any undo and redo.
    #[test]
    fn edits_undo_and_redo_agree_with_a_style_for_each_character() {
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |most: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % u64::try_from(most.max(1)).unwrap()).unwrap()
        };
        let chars = [
            'a',
            'a',
            'b',
            '\n',
            '\u{1F600}',
            '\u{0301}',
            '\u{202E}',
            '\0',
        ];
        let colours = ["#ff0000", "#00ff00", "#ffffff"];
        let base = Base {
            font: Some("Helvetica".into()),
            size: 20.0,
            colour: Some("#ffffff".into()),
            background: None,
        };
        for _ in 0..200 {
            let mut e = Edited::default();
            let mut naive: Vec<(char, TextRun)> = Vec::new();
            for _ in 0..60 {
                let (a, b) = (next(naive.len() + 1), next(naive.len() + 1));
                let (a, b) = (a.min(b), a.max(b));
                match next(5) {
                    0 | 1 => {
                        let text: String = (0..1 + next(3)).map(|_| chars[next(8)]).collect();
                        let style = match a {
                            0 => naive.first(),
                            _ => naive.get(a - 1),
                        };
                        let style = style.map(|(_, s)| s.clone()).unwrap_or_default();
                        // The caret comes from elsewhere: no style waits there.
                        e.next = None;
                        put(&mut e, &text, a);
                        let put: Vec<_> = text.chars().map(|c| (c, style.clone())).collect();
                        naive.splice(a..a, put);
                    }
                    2 => {
                        cut(&mut e, a..b);
                        naive.drain(a..b);
                    }
                    3 => {
                        let colour = colours[next(3)].to_owned();
                        e.restyle(&(a..b), &base, None, |s| s.colour = Some(colour.clone()));
                        for (_, s) in &mut naive[a..b] {
                            s.colour = Some(colour.clone()).filter(|c| c != "#ffffff");
                        }
                    }
                    _ => {
                        let on = next(2) == 0;
                        e.restyle(&(a..b), &base, None, |s| s.bold = on);
                        for (_, s) in &mut naive[a..b] {
                            s.bold = on;
                        }
                    }
                }
                assert_eq!(each(e.words()), naive);
                let mut runs = e.words().runs.clone();
                assert!(
                    !repair_runs(&e.words().text, &mut runs),
                    "as core stores it"
                );
            }
            let last = each(e.words());
            while e.step(true).is_some() {}
            assert_eq!(each(e.words()), Vec::new(), "all of it undone");
            while e.step(false).is_some() {}
            assert_eq!(each(e.words()), last, "and made again");
        }
    }
}
