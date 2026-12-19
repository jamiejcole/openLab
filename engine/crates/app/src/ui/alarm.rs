// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine alarm: an alert card over every window's middle, as the Mac's floating alert. It is
//! not a dialog: it takes no keys, so GO and panic go on working the moment an engine is back.

use eframe::egui::{self, Color32, Frame, Margin, Ui};

use super::controls::Button;
use super::theme::Look;

use super::window::{Do, View};
use crate::strings;

#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub headline: String,
    pub text: String,
}

/// How wide a standard alert is, and how far its words stand in from its buttons.
const WIDTH: f32 = 260.0;
const INDENT: f32 = 7.0;

/// Draws the alarm as the Mac's standard alert: a card over the window's middle, the icon above
/// a bold headline and the words, one Dismiss button; true when it is dismissed.
pub fn draw(ui: &mut Ui, alarm: &Shown) -> bool {
    let look = Look::from(&*ui);
    let mut dismissed = false;
    let frame = Frame::new()
        .fill(look.window)
        .stroke(egui::Stroke::new(1.0, look.line))
        .corner_radius(10)
        .shadow(ui.ctx().global_style().visuals.popup_shadow)
        .inner_margin(Margin {
            left: 15,
            right: 15,
            top: 20,
            bottom: 16,
        });
    static ID: std::sync::OnceLock<egui::Id> = std::sync::OnceLock::new();
    egui::Area::new(*ID.get_or_init(|| egui::Id::unique("engine alarm")))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ui.ctx(), |ui| {
            frame.show(ui, |ui| {
                ui.set_width(WIDTH - 30.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                let width = ui.available_width();
                let (icon, _) =
                    ui.allocate_exact_size(egui::vec2(width, 64.0), egui::Sense::hover());
                if let Some(texture) = super::about::texture(ui.ctx()) {
                    ui.painter().image(
                        texture.id(),
                        egui::Rect::from_min_size(
                            icon.min + egui::vec2(5.0, 0.0),
                            egui::vec2(64.0, 64.0),
                        ),
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                ui.add_space(18.0);
                let text = |ui: &mut Ui, words: &str, font: egui::FontId| {
                    let galley = ui.painter().layout(
                        words.to_owned(),
                        font,
                        look.label,
                        width - 2.0 * INDENT,
                    );
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(width, galley.size().y),
                        egui::Sense::hover(),
                    );
                    response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
                    ui.painter()
                        .galley(rect.min + egui::vec2(INDENT, 0.0), galley, look.label);
                };
                text(ui, &alarm.headline, super::theme::bold(13.0));
                ui.add_space(10.0);
                text(ui, &alarm.text, egui::FontId::proportional(13.0));
                ui.add_space(16.0);
                if Button::new(strings::DISMISS)
                    .default_button(true)
                    .width(width)
                    .height(28.0)
                    .show(ui)
                    .clicked()
                {
                    dismissed = true;
                }
            });
        });
    dismissed
}

pub fn banner(ui: &mut Ui, view: &mut View<'_>, alarm: &Shown) {
    if draw(ui, alarm) {
        view.out.push(Do::DismissAlarm);
    }
}
