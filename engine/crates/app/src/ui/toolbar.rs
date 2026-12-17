// SPDX-License-Identifier: GPL-3.0-or-later

//! The row of cue types: a click adds a cue of that type.

use eframe::egui::{self, Role, Sense, Ui, WidgetInfo, vec2};

use super::actions::{self, Action};
use super::icons::{self, Icon};
use super::window::View;
use crate::strings;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let kinds = actions::toolbox(&view.doc.store.workspace().settings.toolbox_order);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        #[allow(clippy::cast_precision_loss)]
        let count = kinds.len() as f32;
        let width = ((ui.available_width() - 2.0 * (count - 1.0)) / count).clamp(24.0, 72.0);
        for kind in &kinds {
            let (rect, response) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
            let name = strings::kind(kind);
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
            let fill = if response.is_pointer_button_down_on() {
                look.selection
            } else if response.hovered() {
                look.line
            } else {
                look.bar
            };
            ui.painter().rect_filled(rect, 3.0, fill);
            icons::draw(
                ui.painter(),
                egui::Rect::from_center_size(rect.center(), vec2(16.0, 16.0)),
                Icon::Kind(kind),
                look.text,
            );
            let keys = actions::chord_text(Action::Add(kind), &kinds);
            let tip = if keys.is_empty() {
                name.to_owned()
            } else {
                format!("{name} ({keys})")
            };
            if response.on_hover_text(tip).clicked() {
                view.act(Action::Add(kind));
            }
        }
    });
}
