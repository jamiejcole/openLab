// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine alarm: a band across the top of every window, over everything else in it. It is not
//! a dialog: it takes no keys, so GO and panic go on working the moment an engine is back.

use eframe::egui::{self, Align, Color32, Frame, Layout, Margin, Panel, RichText, Ui};

use super::window::{Do, View};
use crate::strings;

#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub headline: String,
    pub text: String,
    /// Still going on: it cannot be put away.
    pub lasting: bool,
}

/// Draws the band; true when it is dismissed.
pub fn draw(ui: &mut Ui, alarm: &Shown) -> bool {
    let fill = if alarm.lasting {
        Color32::from_rgb(190, 20, 24)
    } else {
        Color32::from_rgb(150, 84, 0)
    };
    let mut dismissed = false;
    Panel::top("alarm")
        .frame(
            Frame::new()
                .fill(fill)
                .inner_margin(Margin::symmetric(16, 12)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !alarm.lasting
                        && ui
                            .add(egui::Button::new(strings::DISMISS).sense(egui::Sense::CLICK))
                            .clicked()
                    {
                        dismissed = true;
                    }
                    ui.with_layout(Layout::top_down(Align::Min), |ui| {
                        ui.label(
                            RichText::new(&alarm.headline)
                                .size(22.0)
                                .color(Color32::WHITE),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&alarm.text).size(14.0).color(Color32::WHITE),
                            )
                            .wrap(),
                        );
                    });
                });
            });
        });
    dismissed
}

pub fn banner(ui: &mut Ui, view: &mut View<'_>, alarm: &Shown) {
    if draw(ui, alarm) {
        view.out.push(Do::DismissAlarm);
    }
}
