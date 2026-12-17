// SPDX-License-Identifier: GPL-3.0-or-later

//! The workspace's cue lists.

use eframe::egui::{self, FontId, Panel, Role, ScrollArea, Sense, Ui, WidgetInfo, vec2};
use openlab_core::{Command, CueListId};

use crate::strings;
use crate::ui::cue_list::clipped;
use crate::ui::questions::{Kind, Question};
use crate::ui::window::{Do, View};

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let editable = !view.doc.show_mode();
    let store = &view.doc.store;
    if editable {
        Panel::bottom("new-list")
            .frame(egui::Frame::new().inner_margin(6))
            .show(ui, |ui| {
                if ui.button(strings::NEW_LIST).clicked() {
                    let index = store.workspace().cue_lists.len();
                    let id = CueListId(uuid::Uuid::new_v4());
                    view.edit(Command::AddCueList {
                        index,
                        id,
                        name: strings::list_name(index + 1),
                    });
                    view.win.show_list_when_made = Some(id);
                }
            });
    }
    let lists = &store.workspace().cue_lists;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for list in lists {
            let on = list.id == view.win.list;
            let size = vec2(ui.available_width(), 26.0);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, on, &list.name));
            let text = if on {
                ui.painter().rect_filled(rect, 0.0, look.selection);
                look.on_selection
            } else {
                look.text
            };
            let cell = rect.shrink2(vec2(10.0, 0.0));
            clipped(
                ui.painter(),
                cell,
                0.0,
                &list.name,
                &FontId::proportional(13.0),
                text,
            );
            if response.clicked() {
                view.win.show_list(list.id);
            }
            response.context_menu(|ui| {
                ui.add_enabled_ui(editable, |ui| {
                    if ui.button(strings::RENAME).clicked() {
                        ask(view, Kind::RenameList { list: list.id }, list.name.clone());
                        ui.close();
                    }
                    let delete = egui::Button::new(strings::DELETE_LIST);
                    if ui.add_enabled(lists.len() > 1, delete).clicked() {
                        ask(
                            view,
                            Kind::DeleteList {
                                list: list.id,
                                name: list.name.clone(),
                                cues: store.index().list_order(list.id).len(),
                            },
                            String::new(),
                        );
                        ui.close();
                    }
                });
            });
        }
    });
}

fn ask(view: &mut View<'_>, kind: Kind, text: String) {
    view.out.push(Do::Question(Question::with(kind, text)));
}
