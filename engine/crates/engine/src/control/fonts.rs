// SPDX-License-Identifier: GPL-3.0-or-later

//! Which fonts Text cues name are on this machine (`missing_font`, CT-05): the stage host, the
//! only process that draws, is asked about each font name once (`check_fonts`), and what it
//! answers is handed to every open document's cue engine (`Input::FontStatus`). Only the cues
//! an edit touched are looked at, so typing into a Text cue in a large show costs the edit.

use std::collections::{BTreeSet, HashMap};

use openlab_core::stage_link::{MAX_CHECK_FONTS, ToStage};
use openlab_core::{Cue, CueId, CueKind, Input, MAX_FONT_NAME_BYTES};

use super::{Control, DocCx};

/// Most distinct font names kept. A show naming more has the rest never checked, so they raise
/// no problem: a hostile file cannot grow the engine's memory.
const MAX_FONTS: usize = 1024;
/// Most cues an edit's footprint is followed cue by cue; a bigger one scans the whole show.
const MAX_TOUCHED: usize = 1024;

/// The fonts asked about, and what the stage host said.
#[derive(Default)]
pub(super) struct FontChecks {
    /// Each font name a Text cue has named: `None` while the stage host has not answered,
    /// else whether it is missing.
    known: HashMap<String, Option<bool>>,
}

impl FontChecks {
    /// Notes `names`; returns those not asked about yet, at most [`MAX_CHECK_FONTS`].
    fn note(&mut self, names: &BTreeSet<String>) -> Vec<String> {
        let mut ask = Vec::new();
        for name in names {
            if self.known.contains_key(name) {
                continue;
            }
            if self.known.len() >= MAX_FONTS || ask.len() >= MAX_CHECK_FONTS {
                break;
            }
            self.known.insert(name.clone(), None);
            ask.push(name.clone());
        }
        ask
    }

    /// What is known of `names` so far, as the cue engine takes it.
    fn status(&self, names: &BTreeSet<String>) -> Vec<(String, bool)> {
        names
            .iter()
            .filter_map(|n| Some((n.clone(), (*self.known.get(n)?)?)))
            .collect()
    }

    /// Whether the stage host said this machine lacks `name`.
    pub(super) fn is_missing(&self, name: &str) -> bool {
        matches!(self.known.get(name), Some(Some(true)))
    }

    /// A new stage host: everything is asked again, as its fonts may differ.
    pub(super) fn forget(&mut self) {
        self.known.clear();
    }

    /// The stage host's answer: each of `checked` is missing or there.
    fn answer(&mut self, checked: &[String], missing: &[String]) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        for name in checked {
            // Only names asked about: nothing else is kept.
            if let Some(slot) = self.known.get_mut(name) {
                let gone = missing.contains(name);
                *slot = Some(gone);
                out.push((name.clone(), gone));
            }
        }
        out
    }
}

/// The fonts of `cue` if it is a Text cue (its own and its styled parts'), those whose names the
/// link takes.
fn text_fonts(cue: &Cue) -> Vec<&str> {
    match &cue.kind {
        CueKind::Text { style, .. } => (style.fonts().into_iter())
            .filter(|f| f.len() <= MAX_FONT_NAME_BYTES)
            .collect(),
        _ => Vec::new(),
    }
}

fn collect(cue: &Cue, into: &mut BTreeSet<String>) {
    for font in text_fonts(cue) {
        into.insert(font.to_owned());
    }
    for child in cue.children() {
        collect(child, into);
    }
}

impl DocCx<'_> {
    /// Notes the cues an edit touched (`touched`), or every cue (`all`): their fonts are asked
    /// about at the next [`Self::fonts_tick`].
    pub(super) fn touch_fonts(&mut self, touched: impl IntoIterator<Item = CueId>) {
        if self.doc.fonts_scan {
            return;
        }
        for id in touched {
            if self.doc.fonts_touched.len() >= MAX_TOUCHED {
                self.doc.fonts_scan = true;
                self.doc.fonts_touched.clear();
                return;
            }
            self.doc.fonts_touched.insert(id);
        }
    }

    /// Asks the stage host about the fonts of the cues noted since the last tick that it was
    /// not asked about, and tells the cue engine what is known of them.
    pub(super) fn fonts_tick(&mut self) {
        if !self.doc.fonts_scan && self.doc.fonts_touched.is_empty() {
            return;
        }
        let mut names = BTreeSet::new();
        if std::mem::take(&mut self.doc.fonts_scan) {
            for cue in self.doc.model.ws().cues() {
                for font in text_fonts(cue) {
                    names.insert(font.to_owned());
                }
            }
            self.doc.fonts_touched.clear();
        } else {
            for id in std::mem::take(&mut self.doc.fonts_touched) {
                let index = self.doc.media.index();
                if index.contains(id)
                    && let Some(cue) = index.locate(self.doc.model.ws(), id)
                {
                    collect(cue, &mut names);
                }
            }
        }
        if names.is_empty() {
            return;
        }
        let ask = self.eng.fonts.note(&names);
        if !ask.is_empty()
            && let Some(host) = self.eng.stages_host()
        {
            host.picture(ToStage::CheckFonts { fonts: ask });
        }
        let known = self.eng.fonts.status(&names);
        if !known.is_empty() {
            let now = self.eng.now();
            self.feed(Input::FontStatus { fonts: known }, now);
        }
    }
}

impl Control {
    /// The stage host answered `check_fonts`: every open document's cue engine is told.
    pub(super) fn fonts_answered(&mut self, checked: &[String], missing: &[String]) {
        let known = self.eng.fonts.answer(checked, missing);
        if known.is_empty() {
            return;
        }
        let now = self.eng.now();
        self.each_doc(|cx| {
            cx.feed(
                Input::FontStatus {
                    fonts: known.clone(),
                },
                now,
            );
        });
    }

    /// A stage host started: every font is asked about again, from every document.
    pub(super) fn fonts_host_started(&mut self) {
        self.eng.fonts.forget();
        for doc in &mut self.docs {
            doc.fonts_scan = true;
        }
    }
}
