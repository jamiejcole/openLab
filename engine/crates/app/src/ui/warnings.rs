// SPDX-License-Identifier: GPL-3.0-or-later

//! The Warnings window: the cues with a problem, what is wrong with the workspace or the computer,
//! and what went wrong while running.

use eframe::egui::{self, RichText, ScrollArea, Ui};
use openlab_core::CueId;

use super::actions::Action;
use super::tool_window::{self, Tool, Which};
use super::window::{Do, View};
use crate::store::Store;
use crate::{cues, strings};

/// What the footer counts: things that are wrong now.
pub fn count(store: &Store) -> usize {
    store.broken().count() + store.warnings.len()
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.warnings_open {
        return;
    }
    let mut open = true;
    // Until Warnings and the log are the pages of one status window, each is a window of the
    // status window's size.
    let title = strings::action(Action::Warnings);
    tool_window::show(
        ctx,
        view,
        Which::of(Tool::Status),
        title,
        &mut open,
        contents,
    );
    view.win.warnings_open = open;
}

fn contents(ui: &mut Ui, view: &mut View<'_>) {
    let store = &view.doc.store;
    let name = |id: CueId| {
        store
            .cue(id)
            .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
    };
    // In the order of the lists.
    let mut broken: Vec<CueId> = store.broken().map(|(id, _)| id).collect();
    broken.sort_by_key(|id| store.index().path(*id));
    let nothing =
        broken.is_empty() && store.warnings.is_empty() && store.runtime_warnings.is_empty();
    if nothing {
        ui.label(strings::WARNINGS_NONE);
        return;
    }
    let mut reveal = None;
    let mut line = |ui: &mut Ui, cue: Option<CueId>, text: &str| {
        ui.vertical(|ui| {
            if let Some(cue) = cue {
                let button = egui::Button::new(RichText::new(name(cue)).strong())
                    .frame(false)
                    .truncate();
                if ui.add(button).on_hover_text(strings::SHOW_TARGET).clicked() {
                    reveal = Some(cue);
                }
            }
            ui.add(egui::Label::new(text).wrap());
        });
        ui.separator();
    };
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if !broken.is_empty() {
            ui.label(RichText::new(strings::WARNINGS_CUES).color(view.look.dim));
            for id in &broken {
                let text: Vec<String> = store
                    .problems(*id)
                    .iter()
                    .map(|p| strings::problem(p, &name))
                    .collect();
                line(ui, Some(*id), &text.join("\n"));
            }
        }
        if !store.warnings.is_empty() {
            ui.label(RichText::new(strings::WARNINGS_WORKSPACE).color(view.look.dim));
            for warning in &store.warnings {
                let (text, cue) = strings::warning(warning, &name);
                line(ui, cue, &text);
            }
        }
        if !store.runtime_warnings.is_empty() {
            ui.label(RichText::new(strings::WARNINGS_RUNNING).color(view.look.dim));
            for warning in store.runtime_warnings.iter().rev() {
                let (text, cue) = strings::warning(warning, &name);
                line(ui, cue, &text);
            }
        }
    });
    if let Some(cue) = reveal {
        view.out.push(Do::Reveal(cue));
    }
}
