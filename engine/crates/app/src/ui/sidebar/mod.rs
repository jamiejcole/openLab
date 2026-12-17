// SPDX-License-Identifier: GPL-3.0-or-later

//! The sidebar: the cue lists, or the cues that are playing.

pub mod active;
mod lists;

use eframe::egui::{self, RichText, Ui, vec2};

use super::window::{SidebarTab, View};
use crate::strings;
use crate::ui::actions::Action;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let active = active::cues(&view.doc.store);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.x = 2.0;
        let width = (ui.available_width() - 8.0) / 2.0;
        for (tab, name) in [
            (
                SidebarTab::Lists,
                strings::action(Action::ShowLists).to_owned(),
            ),
            (SidebarTab::Active, strings::active_tab(active.len())),
        ] {
            let on = view.win.sidebar_tab == tab;
            let button = egui::Button::selectable(on, RichText::new(name).size(12.0))
                .frame(true)
                .min_size(vec2(width, 22.0));
            if ui.add(button).clicked() {
                view.win.sidebar_tab = tab;
            }
        }
    });
    ui.add_space(4.0);
    match view.win.sidebar_tab {
        SidebarTab::Lists => lists::show(ui, view),
        SidebarTab::Active => active::show(ui, view, &active),
    }
}
