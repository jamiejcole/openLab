// SPDX-License-Identifier: GPL-3.0-or-later

//! The bottom line: the mode, the newest notice or the number of cues, and what is shown.

use std::time::Duration;

use eframe::egui::{self, Align, Layout, RichText, Role, Ui, WidgetInfo, vec2};

use super::actions::Action;
use super::icons::{self, Icon};
use super::window::View;
use crate::strings;

/// How long a notice stays before the cue count takes its place.
const NOTICE_FOR: f64 = 8.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let show_mode = view.doc.show_mode();
    let store = &view.doc.store;
    ui.horizontal(|ui| {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (on, name, action) in [
                (!show_mode, strings::MODE_EDIT, Action::EditMode),
                (show_mode, strings::MODE_SHOW, Action::ShowMode),
            ] {
                let button = egui::Button::selectable(on, RichText::new(name).size(12.0))
                    .frame(true)
                    .min_size(vec2(46.0, 20.0));
                let response = ui.add(button);
                let said = strings::action(action);
                response.widget_info(|| WidgetInfo::selected(Role::Button, true, on, said));
                if response.clicked() && !on {
                    view.act(action);
                }
            }
        });
        let size = vec2(26.0, 20.0);
        if !show_mode {
            let on = view.win.layout.toolbar;
            if icons::button(
                ui,
                Icon::Toolbar,
                size,
                strings::action(Action::ToggleToolbar),
                on,
            )
            .clicked()
            {
                view.act(Action::ToggleToolbar);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let settings = strings::action(Action::Settings);
            if icons::button(ui, Icon::Settings, size, settings, view.win.settings_open).clicked() {
                view.act(Action::Settings);
            }
            let sidebar = strings::action(Action::ToggleSidebar);
            if icons::button(ui, Icon::Sidebar, size, sidebar, view.win.layout.sidebar).clicked() {
                view.act(Action::ToggleSidebar);
            }
            if !show_mode {
                let name = strings::action(Action::ToggleInspector);
                let on = view.win.layout.inspector;
                if icons::button(ui, Icon::Inspector, size, name, on).clicked() {
                    view.act(Action::ToggleInspector);
                }
            }
            let count = super::warnings::count(store);
            let name = strings::action(Action::Warnings);
            if icons::button(ui, Icon::Warning, size, name, view.win.warnings_open).clicked() {
                view.act(Action::Warnings);
            }
            if count > 0 {
                let text = RichText::new(count.to_string()).size(12.0);
                ui.label(text.color(look.yellow));
            }
            middle(ui, view);
        });
    });
}

fn middle(ui: &mut Ui, view: &View<'_>) {
    let look = view.look;
    let store = &view.doc.store;
    let left = NOTICE_FOR - (view.now - view.win.notice_at);
    let notice = view.doc.notices.back().filter(|_| left > 0.0);
    let (text, colour) = match notice {
        Some(notice) => {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(left.clamp(0.0, NOTICE_FOR)));
            (notice.clone(), look.text)
        }
        None => match overrides(store) {
            Some(words) => (words, look.red),
            None => {
                let workspace = store.workspace();
                let count = strings::cue_count(store.index().len(), workspace.cue_lists.len());
                (count, look.dim)
            }
        },
    };
    ui.centered_and_justified(|ui| {
        ui.add(egui::Label::new(RichText::new(text).size(12.0).color(colour)).truncate());
    });
}

/// What the footer says while an override is on, as the cue count's place is used for it.
fn overrides(store: &crate::store::Store) -> Option<String> {
    let status = store.status.as_ref()?;
    let midi = &status.midi_overrides;
    let output = status.network_output_disabled
        || status.timecode_output_disabled
        || midi.voice_output_disabled
        || midi.msc_output_disabled
        || midi.sysex_output_disabled;
    let words = [
        output.then_some(strings::FOOTER_OUTPUT_OVERRIDE),
        midi.any_input_disabled()
            .then_some(strings::FOOTER_INPUT_OVERRIDE),
    ];
    let words: Vec<&str> = words.into_iter().flatten().collect();
    (!words.is_empty()).then(|| words.join(" \u{b7} "))
}
