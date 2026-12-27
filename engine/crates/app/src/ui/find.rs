// SPDX-License-Identifier: GPL-3.0-or-later

//! Find (ED-09): a bar in the place of the cue-type row that finds the cues of the shown cue list
//! whose number, name, notes, file name, Network message or Text cue's words hold the typed text,
//! ignoring case.
//! Next and Previous select a found cue as a click would, wrapping round; Select Found selects
//! them all. There is no replace, and it is closed in Show Mode.

use eframe::egui::{self, Key, Role, Ui, Vec2, WidgetInfo};

use super::controls::{self, Bezel, Button, Size};
use super::theme::Look;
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
    /// The cursor is in the field.
    pub typing: bool,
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

/// Whether a field of the cue holds `text`, which is in lower case. The short fields are looked at
/// first and nothing is copied that need not be: this runs each frame the bar is up.
fn holds(store: &Store, cue: &Cue, text: &str) -> bool {
    let has = |field: &str| field.to_lowercase().contains(text);
    let file = cue
        .kind
        .media()
        .and_then(|m| m.as_str().rsplit(['/', '\\']).find(|p| !p.is_empty()));
    cue.number.as_deref().is_some_and(has)
        || has(&cue.name)
        || has(&cues::label(store, cue))
        || file.is_some_and(has)
        || has(&cue.notes)
        || match &cue.kind {
            CueKind::Network { send, .. }
                if !cues::message_type(store.workspace(), cue).is_osc() =>
            {
                has(&send.text)
            }
            CueKind::Network { address, args, .. } => {
                has(address)
                    || args.iter().any(|a| match a {
                        OscArg::Int { value } => has(&value.to_string()),
                        OscArg::Float { value } => has(&value.to_string()),
                        OscArg::String { value } => has(value),
                        OscArg::Bool { value } => has(&value.to_string()),
                    })
            }
            CueKind::Text { style, .. } => has(&style.text),
            _ => false,
        }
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

/// Every cue of the list, in closed groups too, in the order Find walks them.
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
    let look = view.look;
    ui.add_space(0.0);
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_space(10.0);
        controls::label(
            ui,
            strings::FIND_LABEL,
            controls::font(Size::Regular),
            look.label,
            None,
        );
        let find = &view.win.find;
        let searching = !find.query.trim().is_empty();
        let count = match (searching, find.current) {
            (false, _) => String::new(),
            (true, Some(c)) => {
                let at = find.matches.iter().position(|m| *m == c).unwrap_or(0);
                strings::find_of(at + 1, find.matches.len())
            }
            (true, None) => strings::find_found(find.matches.len()),
        };
        let any = !find.matches.is_empty();
        // A textured button's title has the push button's room each side.
        let titled = |ui: &Ui, title| {
            let width = controls::text_width(ui, title, Size::Regular).ceil() + 24.0;
            Button::new(title).bezel(Bezel::Textured).width(width)
        };
        let select = titled(ui, strings::FIND_SELECT_FOUND);
        let done = titled(ui, strings::FIND_DONE);
        let arrow = Vec2::new(28.0, Size::Regular.height() - 1.0);
        // The field takes what the rest leaves, never under 120; the count has 70 at least.
        let rest = 70.0 + 2.0 * arrow.x + select.fitting(ui).x + done.fitting(ui).x + 6.0 * 8.0;
        let width = (ui.available_width() - rest + 9.0).max(120.0);
        let response = controls::search(
            ui,
            &mut view.win.find.query,
            width,
            Size::Regular,
            strings::FIND_LABEL,
            strings::FIND_HINT,
        );
        view.win.find.typing = response.has_focus();
        let find = &mut view.win.find;
        if find.focus {
            find.focus = false;
            response.request_focus();
            super::cue_list::select_all(ui.ctx(), response.id);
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
        ui.allocate_ui_with_layout(
            Vec2::new(70.0, 16.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                controls::label(ui, &count, controls::font(Size::Regular), look.dim, None);
            },
        );
        for (forward, tip) in [(false, strings::FIND_PREVIOUS), (true, strings::FIND_NEXT)] {
            let clicked = ui
                .add_enabled_ui(any, |ui| {
                    let r = Button::new("")
                        .bezel(Bezel::Textured)
                        .width(arrow.x)
                        .show(ui);
                    chevron(ui, r.rect, forward, any, &look);
                    r.widget_info(|| WidgetInfo::labeled(Role::Button, any, tip));
                    r
                })
                .inner
                .on_hover_text(tip)
                .clicked();
            if clicked || (forward && entered) {
                view.out.push(Do::Find(Some(forward)));
                if entered {
                    view.win.find.focus = true;
                }
            }
        }
        if ui.add_enabled_ui(any, |ui| select.show(ui)).inner.clicked() {
            view.out.push(Do::Find(None));
        }
        if done.show(ui).clicked() {
            view.win.find.close();
        }
    });
}

/// The arrow of a Previous or Next button: a chevron, as the system's symbol draws it.
fn chevron(ui: &Ui, rect: egui::Rect, forward: bool, on: bool, look: &Look) {
    let c = rect.center();
    let (dx, h) = (if forward { -2.5 } else { 2.5 }, 4.5);
    let tip = c + egui::vec2(-dx, 0.0);
    let colour = if on { look.accent } else { look.dim };
    let stroke = egui::Stroke::new(1.6, colour);
    ui.painter()
        .line_segment([c + egui::vec2(dx, -h), tip], stroke);
    ui.painter()
        .line_segment([tip, c + egui::vec2(dx, h)], stroke);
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
