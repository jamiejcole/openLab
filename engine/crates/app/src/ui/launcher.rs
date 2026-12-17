// SPDX-License-Identifier: GPL-3.0-or-later

//! What the app shows with no workspace open: new, open, and the recent ones.

use eframe::egui::{self, RichText, ScrollArea, Ui, vec2};

use super::actions::Action;
use super::theme::Look;
use crate::strings;

/// `ready`: an engine answers. `busy`: a workspace is being opened.
pub fn show(ui: &mut Ui, recent: &[String], ready: bool, busy: bool) -> Option<Action> {
    let look = Look::from(ui);
    let mut chosen = None;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.08).min(60.0));
        ui.label(RichText::new(strings::APP_NAME).size(30.0));
        ui.add_space(16.0);
        ui.set_max_width(420.0);
        ui.add_enabled_ui(ready && !busy, |ui| {
            for (name, action) in [
                (strings::LAUNCH_NEW, Action::New),
                (strings::LAUNCH_OPEN, Action::Open),
                (strings::settings::LAUNCH_QLAB, Action::NewFromQlab),
            ] {
                let button =
                    egui::Button::new(RichText::new(name).size(15.0)).min_size(vec2(280.0, 38.0));
                if ui.add(button).clicked() {
                    chosen = Some(action);
                }
            }
            ui.add_space(20.0);
            ui.label(RichText::new(strings::RECENT).color(look.dim));
            if recent.is_empty() {
                ui.label(RichText::new(strings::NO_RECENT).color(look.dim));
            }
            ScrollArea::vertical()
                .max_height((ui.available_height() - 60.0).max(80.0))
                .show(ui, |ui| {
                    for (i, path) in recent.iter().enumerate() {
                        let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                        let button = egui::Button::new(name)
                            .frame(false)
                            .truncate()
                            .min_size(vec2(280.0, 24.0));
                        if ui.add(button).on_hover_text(path).clicked() {
                            chosen = Some(Action::OpenRecent(i));
                        }
                    }
                });
        });
        ui.add_space(12.0);
        let state = if !ready {
            strings::STARTING
        } else if busy {
            strings::OPENING
        } else {
            ""
        };
        ui.label(RichText::new(state).color(look.dim));
    });
    chosen
}
