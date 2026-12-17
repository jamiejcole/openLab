// SPDX-License-Identifier: GPL-3.0-or-later

//! Workspace Settings: one file per page. A page draws from the workspace's settings and pushes
//! [`Do::Settings`]; Show Mode does not lock it.
//!
//! [`Do::Settings`]: super::window::Do::Settings

mod general;

use eframe::egui::{self, Ui};

use super::actions::Action;
use super::window::View;
use crate::strings;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    General,
}

impl Page {
    const ALL: [Self; 1] = [Self::General];

    fn name(self) -> &'static str {
        match self {
            Self::General => strings::PAGE_GENERAL,
        }
    }
}

pub fn window(ctx: &egui::Context, view: &mut View<'_>) {
    if !view.win.settings_open {
        return;
    }
    let mut open = true;
    egui::Window::new(strings::action(Action::Settings).trim_end_matches('.'))
        .id(egui::Id::unique(("settings", view.win.key.0)))
        .open(&mut open)
        .default_size([560.0, 380.0])
        .show(ctx, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(120.0);
                    for page in Page::ALL {
                        let on = view.win.settings_page == page;
                        if ui.selectable_label(on, page.name()).clicked() {
                            view.win.settings_page = page;
                        }
                    }
                });
                ui.separator();
                ui.vertical(|ui| show(ui, view));
            });
        });
    view.win.settings_open = open;
}

fn show(ui: &mut Ui, view: &mut View<'_>) {
    match view.win.settings_page {
        Page::General => general::show(ui, view),
    }
}
