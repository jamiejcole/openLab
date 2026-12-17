// SPDX-License-Identifier: GPL-3.0-or-later

//! Find (ED-09): a bar in the place of the cue-type row that finds the cues of the shown cue list
//! whose number, name, notes, file name or Network message hold the typed text, ignoring case.
//! Next and Previous select a found cue as a click would, wrapping round; Select Found selects
//! them all. There is no replace, and it is closed in Show Mode.

use eframe::egui::{self, Button, Key, Role, TextEdit, Ui, WidgetInfo};
use openlab_core::{Cue, CueId, CueKind, OscArg};

use super::window::{Do, View};
use crate::cues;
use crate::store::Store;
use crate::strings;

/// What Find holds for one workspace window.
#[derive(Default)]
pub struct State {
    pub open: bool,
    /// The cursor is to go to the field on the next frame.
    focus: bool,
    pub query: String,
    /// The found cues of the shown list, in list order: worked out again each frame they are
    /// drawn, so they follow every edit.
    pub matches: Vec<CueId>,
    /// The found cue Next or Previous last went to.
    pub current: Option<CueId>,
}

impl State {
    pub fn found(&self, cue: CueId) -> bool {
        self.open && self.matches.contains(&cue)
    }

    /// Ctrl+F: the bar opens; with it open and the cursor elsewhere, the cursor goes to its field;
    /// with the cursor in it, it closes.
    pub fn toggle(&mut self, typing_here: bool) {
        if !self.open {
            self.open = true;
            self.focus = true;
        } else if typing_here {
            self.close();
        } else {
            self.focus = true;
        }
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }
}

/// The field's id, so Ctrl+F can tell whether the cursor is in it.
pub fn field_id() -> egui::Id {
    egui::Id::unique("find field")
}

/// The cues of the list (depth first, collapsed groups included) that hold `text`.
pub fn matches(store: &Store, cues: &[Cue], text: &str) -> Vec<CueId> {
    let text = text.trim().to_lowercase();
    let mut found = Vec::new();
    if text.is_empty() {
        return found;
    }
    fn walk(store: &Store, cues: &[Cue], text: &str, found: &mut Vec<CueId>) {
        for cue in cues {
            if holds(store, cue, text) {
                found.push(cue.id);
            }
            walk(store, cue.children(), text, found);
        }
    }
    walk(store, cues, &text, &mut found);
    found
}

fn holds(store: &Store, cue: &Cue, text: &str) -> bool {
    let file = cue
        .kind
        .media()
        .and_then(|m| m.as_str().rsplit(['/', '\\']).find(|p| !p.is_empty()))
        .unwrap_or_default();
    let mut fields = vec![
        cue.number.clone().unwrap_or_default(),
        cue.name.clone(),
        cues::label(store, cue).into_owned(),
        cue.notes.clone(),
        file.to_owned(),
    ];
    if let CueKind::Network { address, args, .. } = &cue.kind {
        fields.push(address.clone());
        fields.extend(args.iter().map(|a| match a {
            OscArg::Int { value } => value.to_string(),
            OscArg::Float { value } => value.to_string(),
            OscArg::String { value } => value.clone(),
            OscArg::Bool { value } => value.to_string(),
        }));
    }
    fields.iter().any(|f| f.to_lowercase().contains(text))
}

/// Where Next (`forward`) or Previous goes in `matches` from the current one, wrapping. With none
/// current yet Next takes the first found after `anchor` in `order`, Previous the last before it.
pub fn step(
    matches: &[CueId],
    current: Option<usize>,
    forward: bool,
    anchor: Option<CueId>,
    order: &[CueId],
) -> Option<usize> {
    let count = matches.len();
    if count == 0 {
        return None;
    }
    if let Some(current) = current.filter(|c| *c < count) {
        return Some((current + if forward { 1 } else { count - 1 }) % count);
    }
    let Some(at) = anchor.and_then(|a| order.iter().position(|c| *c == a)) else {
        return Some(if forward { 0 } else { count - 1 });
    };
    let place = |cue: &CueId| order.iter().position(|c| c == cue);
    if forward {
        Some(
            matches
                .iter()
                .position(|m| place(m) > Some(at))
                .unwrap_or(0),
        )
    } else {
        Some(
            matches
                .iter()
                .rposition(|m| place(m).is_some_and(|p| p < at))
                .unwrap_or(count - 1),
        )
    }
}

/// Every cue of the list in the order Find walks them.
pub fn order(cues: &[Cue]) -> Vec<CueId> {
    let mut out = Vec::new();
    fn walk(cues: &[Cue], out: &mut Vec<CueId>) {
        for cue in cues {
            out.push(cue.id);
            walk(cue.children(), out);
        }
    }
    walk(cues, &mut out);
    out
}

/// The bar. Return steps to the next found cue; Esc (panic first, as everywhere) closes it.
pub fn bar(ui: &mut Ui, view: &mut View<'_>) {
    let store = &view.doc.store;
    let cues = store
        .list(view.win.list)
        .map(|l| l.cues.as_slice())
        .unwrap_or_default();
    let find = &mut view.win.find;
    find.matches = matches(store, cues, &find.query);
    if find.current.is_some_and(|c| !find.matches.contains(&c)) {
        find.current = None;
    }
    ui.horizontal(|ui| {
        ui.label(strings::FIND_LABEL);
        let field = TextEdit::singleline(&mut view.win.find.query)
            .id(field_id())
            .hint_text(strings::FIND_HINT)
            .desired_width(320.0);
        let response = ui.add(field);
        response.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, strings::FIND_LABEL));
        let find = &mut view.win.find;
        if find.focus {
            find.focus = false;
            response.request_focus();
        }
        if response.changed() {
            find.current = None;
        }
        let entered = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        // Esc in the field closes the bar, after the panic every Esc is.
        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            find.close();
            return;
        }
        let any = !find.matches.is_empty();
        let searching = !find.query.trim().is_empty();
        let count = match (searching, find.current) {
            (false, _) => String::new(),
            (true, Some(c)) => {
                let at = find.matches.iter().position(|m| *m == c).unwrap_or(0);
                strings::find_of(at + 1, find.matches.len())
            }
            (true, None) => strings::find_found(find.matches.len()),
        };
        ui.label(egui::RichText::new(count).color(view.look.dim));
        if ui
            .add_enabled(any, Button::new("\u{2039}"))
            .on_hover_text(strings::FIND_PREVIOUS)
            .clicked()
        {
            view.out.push(Do::Find(Some(false)));
        }
        if ui
            .add_enabled(any, Button::new("\u{203a}"))
            .on_hover_text(strings::FIND_NEXT)
            .clicked()
            || entered
        {
            view.out.push(Do::Find(Some(true)));
            if entered {
                view.win.find.focus = true;
            }
        }
        if ui
            .add_enabled(any, Button::new(strings::FIND_SELECT_FOUND))
            .clicked()
        {
            view.out.push(Do::Find(None));
        }
        if ui.button(strings::FIND_DONE).clicked() {
            view.win.find.close();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u128) -> CueId {
        CueId(uuid::Uuid::from_u128(n))
    }

    #[test]
    fn next_and_previous_wrap_and_start_from_the_selected_cue() {
        let order: Vec<CueId> = (1..=6).map(id).collect();
        let found = [id(2), id(5)];
        assert_eq!(step(&found, Some(1), true, None, &order), Some(0));
        assert_eq!(step(&found, Some(0), false, None, &order), Some(1));
        assert_eq!(step(&found, None, true, Some(id(3)), &order), Some(1));
        assert_eq!(step(&found, None, false, Some(id(3)), &order), Some(0));
        assert_eq!(step(&found, None, true, Some(id(6)), &order), Some(0));
        assert_eq!(step(&found, None, true, None, &order), Some(0));
        assert_eq!(step(&[], None, true, None, &order), None);
    }
}
