// SPDX-License-Identifier: GPL-3.0-or-later

//! Network Outputs: the destinations Network cues send to. A destination a cue uses is not
//! removed; the engine says so.

use crate::ui::theme::semibold;
use eframe::egui::{Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};
use openlab_adapters::Adapter;
use openlab_core::{
    Command, NetworkMessageType, NetworkPatch, NetworkPatchId, NetworkPatchProperty,
    NetworkProtocol,
};

use super::{Form, set};
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons;
use crate::ui::window::View;

/// The page's measures: the gap between its parts, the list's inset and its rows' and
/// columns' gaps, the fixed columns, the least and most of the ones that share the room,
/// and the width the note wraps at.
const STACK_GAP: f32 = 12.0;
const LIST_INSET: f32 = 8.0;
const ROW_GAP: f32 = 8.0;
const COLUMN_GAP: f32 = 6.0;
const GRIP: f32 = 14.0;
const PROTOCOL: f32 = 64.0;
const PORT: f32 = 52.0;
const DELETE: f32 = 24.0;
const NAME_LEAST: f32 = 70.0;
const HOST_LEAST: f32 = 96.0;
const INTERFACE_LEAST: f32 = 136.0;
const INTERFACE_MOST: f32 = 164.0;
const NOTE_WIDTH: f32 = 300.0;
const HEADER_FONT: f32 = 12.0;
const PROTOCOLS: [NetworkProtocol; 2] = [NetworkProtocol::Udp, NetworkProtocol::Tcp];
const LIST_LEAST: f32 = 200.0;

/// The widths of the name, interface and address columns in a list `inner` wide, beside the two
/// columns of pop-ups, `popups` wide together.
fn columns(inner: f32, popups: f32) -> (f32, f32, f32) {
    let room = inner - 2.0 * LIST_INSET - (GRIP + PORT + popups + DELETE) - 7.0 * COLUMN_GAP;
    let interface = (room - NAME_LEAST - HOST_LEAST)
        .floor()
        .clamp(INTERFACE_LEAST, INTERFACE_MOST);
    let spare = room - interface;
    let name = (spare * 0.4).floor().max(NAME_LEAST);
    let host = (spare - name).floor().max(HOST_LEAST);
    (name, interface, host)
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    super::take_adapters(ui, &mut view.win.settings);
    let look = view.look;
    let patches = view.doc.store.workspace().network_patches.clone();
    let page = ui.max_rect();
    let width = ui.available_width();
    let mut form = Form::new(ui);

    // New Destination and the note beside it.
    let add = Button::new(words::NEW_DESTINATION);
    let add_size = add.fitting(ui);
    let mut cell = form.cell(ui, 0.0, add_size.x, add_size.y);
    if add.show(&mut cell).clicked() {
        let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
        let patch = NetworkPatch {
            id: NetworkPatchId(uuid::Uuid::new_v4()),
            name: words::free_name(words::NETWORK_NAME, &names),
            host: "127.0.0.1".to_owned(),
            port: 53000,
            protocol: NetworkProtocol::Udp,
            interface: None,
            message: Default::default(),
        };
        let index = patches.len();
        set(view, Command::AddNetworkPatch { index, patch });
    }
    let small = controls::font(Size::Small);
    let note_x = add_size.x + STACK_GAP;
    let note_w = NOTE_WIDTH.min(width - note_x).max(0.0);
    let note_h = super::text_height(ui, words::NETWORK_NOTE, note_w, small.clone());
    form.y = (add_size.y - note_h) / 2.0;
    form.words(
        ui,
        note_x,
        note_w,
        words::NETWORK_NOTE,
        small,
        look.label_dim,
    );
    form.y = add_size.y.max(note_h) + STACK_GAP;

    // The bordered list down to the bottom of the page.
    let top = page.top() + form.y;
    let bottom = ui.clip_rect().bottom().max(top + LIST_LEAST);
    let list = Rect::from_min_max(pos2(page.left(), top), pos2(page.left() + width, bottom));
    super::list_border(ui, list);
    let mut inner = super::part(ui, list.shrink(1.0), list.shrink(1.0));
    // The pop-up keeps a regular one's insets, which AppKit narrows in a narrow pop-up, so the
    // column widens to fit the longest network rather than cut it short.
    let fitting = |items: &[&str]| {
        let widths = items
            .iter()
            .map(|t| controls::text_width(ui, t, Size::Regular).ceil());
        let (left, right) = (12.0, 36.0 - 8.0);
        PROTOCOL.max(widths.fold(0.0, f32::max) + left + right)
    };
    let message_w = fitting(&NetworkMessageType::ALL.map(words::message_type));
    let protocol_w = fitting(&PROTOCOLS.map(words::protocol));
    let (name_w, interface_w, host_w) = columns(list.width() - 2.0, message_w + protocol_w);
    let widths = [
        GRIP,
        name_w,
        message_w,
        protocol_w,
        interface_w,
        host_w,
        PORT,
        DELETE,
    ];
    let mut remove = None;
    let mut moved = None;
    ScrollArea::both()
        .id_salt("network destinations")
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let room = ui.max_rect().shrink(LIST_INSET - 1.0);
            let mut xs = [0.0; 8];
            let mut x = room.left();
            for (slot, w) in xs.iter_mut().zip(widths) {
                *slot = x;
                x += w + COLUMN_GAP;
            }
            let mut y = room.top();
            let header = (HEADER_FONT * 1.19).ceil();
            let titles = [
                words::COL_NAME,
                words::COL_SENDS,
                words::COL_PROTOCOL,
                words::COL_INTERFACE,
                words::COL_HOST,
                words::COL_PORT,
            ];
            for ((cx, w), text) in xs.iter().zip(widths).skip(1).zip(titles) {
                let rect = Rect::from_min_size(pos2(*cx, y), vec2(w, header));
                let mut cell = super::part(ui, rect, ui.clip_rect());
                controls::label(&mut cell, text, semibold(HEADER_FONT), look.label, None);
            }
            y += header + ROW_GAP;
            let row_h = Size::Regular.field_height();
            let rows: Vec<Rect> = (0..patches.len())
                .map(|at| {
                    let top = y + at as f32 * (row_h + ROW_GAP);
                    Rect::from_min_max(pos2(room.left(), top), pos2(x, top + row_h))
                })
                .collect();
            for (at, (patch, rect)) in patches.iter().zip(&rows).enumerate() {
                let ui = &mut controls::keyed(ui, patch.id.0);
                let grip_rect = Rect::from_min_size(rect.min, vec2(GRIP, row_h));
                let id = ui.make_persistent_id(("network grip", patch.id.0));
                let grip = super::grip(ui, grip_rect, id, words::GRIP);
                if let Some(to) = super::dropped_at(ui, &grip, &rows, at, super::Along::Down) {
                    moved = Some((patch.id, to));
                }
                let cells: Vec<Rect> = xs
                    .iter()
                    .zip(widths)
                    .skip(1)
                    .map(|(cx, w)| Rect::from_min_size(pos2(*cx, rect.top()), vec2(w, row_h)))
                    .collect();
                row(ui, view, at, patch, &cells);
                let Some(last) = cells.last() else {
                    continue;
                };
                let x = Rect::from_center_size(last.center(), vec2(DELETE, DELETE));
                let mut cell = super::part(ui, x, ui.clip_rect());
                if icons::remove(&mut cell, vec2(DELETE, DELETE), words::REMOVE).clicked() {
                    remove = Some(patch.id);
                }
            }
            let end = rows.last().map_or(y, |r| r.bottom());
            ui.allocate_rect(Rect::from_min_max(room.min, pos2(x, end)), Sense::hover());
        });
    if patches.is_empty() {
        super::empty_over(ui, look, list, 56.0, words::NETWORK_EMPTY);
    }
    if let Some((id, index)) = moved {
        set(view, Command::MoveNetworkPatch { id, index });
    }
    if let Some(id) = remove {
        set(
            view,
            Command::RemoveNetworkPatch {
                id,
                even_if_used: false,
            },
        );
    }
    form.y = bottom - page.top();
    form.right = width;
    form.end(ui);
}

/// A destination's cells: name, network, interface, address and port, each in its column.
fn row(ui: &mut Ui, view: &mut View<'_>, at: usize, patch: &NetworkPatch, cells: &[Rect]) {
    let id = patch.id;
    let put = |view: &mut View<'_>, property| {
        set(view, Command::SetNetworkPatchProperty { id, property });
    };
    let [
        name_at,
        message_at,
        protocol_at,
        interface_at,
        host_at,
        port_at,
        ..,
    ] = cells
    else {
        return;
    };
    let clip = ui.clip_rect();
    let mut cell = super::part(ui, *name_at, clip);
    let name = words::row_field(words::COL_NAME, at);
    let state = &mut view.win.settings;
    if let Some(value) = super::text(&mut cell, state, &name, &patch.name, name_at.width()) {
        put(view, NetworkPatchProperty::Name { value });
    }

    let said = words::row_field(words::COL_SENDS, at);
    let types = NetworkMessageType::ALL.map(|t| (t, words::message_type(t)));
    if let Some(value) = choice(ui, *message_at, &said, patch.message, &types) {
        put(view, NetworkPatchProperty::Message { value });
    }
    let said = words::row_field(words::COL_PROTOCOL, at);
    let protocols = PROTOCOLS.map(|p| (p, words::protocol(p)));
    if let Some(value) = choice(ui, *protocol_at, &said, patch.protocol, &protocols) {
        put(view, NetworkPatchProperty::Protocol { value });
    }

    // The interface is a pop-up, as the Mac's (WorkspaceSettingsWindowController+Network.swift
    // and NetworkInterfaces.swift:48).
    let mut cell = super::part(ui, *interface_at, clip);
    super::off_elsewhere(&mut cell, view);
    let enabled = cell.is_enabled();
    let choices = interface_choices(
        patch.interface.as_deref(),
        view.win.settings.adapters.as_deref(),
    );
    let shown = choices
        .iter()
        .find(|(_, value)| *value == patch.interface)
        .map_or_else(
            || words::INTERFACE_AUTOMATIC.to_owned(),
            |(title, _)| title.clone(),
        );
    let mut chosen = None;
    let (response, _) = controls::popup(
        &mut cell,
        &shown,
        Some(interface_at.width()),
        Size::Regular,
        false,
        |ui| {
            for (title, value) in &choices {
                if controls::menu_choice(ui, *value == patch.interface, title).clicked() {
                    chosen = Some(value.clone());
                }
            }
        },
    );
    // Opening it reads the adapters again: one may have come or gone.
    if response.clicked() {
        super::read_adapters(&mut view.win.settings);
    }
    let said = words::row_field(words::COL_INTERFACE, at);
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, enabled, &said);
        info.current_text_value = Some(shown.clone());
        info
    });
    if let Some(value) = chosen
        && value != patch.interface
    {
        put(view, NetworkPatchProperty::Interface { value });
    }

    let mut cell = super::part(ui, *host_at, clip);
    let name = words::row_field(words::COL_HOST, at);
    let state = &mut view.win.settings;
    if let Some(value) = super::text(&mut cell, state, &name, &patch.host, host_at.width()) {
        put(
            view,
            NetworkPatchProperty::Host {
                value: value.trim().to_owned(),
            },
        );
    }

    let mut cell = super::part(ui, *port_at, clip);
    let name = words::row_field(words::COL_PORT, at);
    let port = f64::from(patch.port);
    if let Some(value) = super::number(&mut cell, view, &name, port, 1.0..=65535.0, port_at.width())
    {
        put(
            view,
            NetworkPatchProperty::Port {
                value: value as u16,
            },
        );
    }
}

/// A cell's pop-up of fixed choices: the one picked, when it is another.
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    at: Rect,
    said: &str,
    now: T,
    items: &[(T, &'static str)],
) -> Option<T> {
    let mut cell = super::part(ui, at, ui.clip_rect());
    let shown = (items.iter().find(|(item, _)| *item == now)).map_or("", |(_, title)| *title);
    let mut picked = None;
    let (response, _) = controls::popup(
        &mut cell,
        shown,
        Some(at.width()),
        Size::Regular,
        false,
        |ui| {
            for (item, title) in items {
                if controls::menu_choice(ui, *item == now, *title).clicked() && *item != now {
                    picked = Some(*item);
                }
            }
        },
    );
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, true, said);
        info.current_text_value = Some(shown.to_string());
        info
    });
    picked
}

/// The interface pop-up's entries, each with what it stores: the system's choice, then this
/// computer's adapters, then the stored one if it is not among them (a show moved from another
/// computer keeps its choice, marked, until it is changed). Before the adapters are read
/// nothing is called missing.
fn interface_choices(
    stored: Option<&str>,
    adapters: Option<&[Adapter]>,
) -> Vec<(String, Option<String>)> {
    let mut out = vec![(words::INTERFACE_AUTOMATIC.to_owned(), None)];
    let listed = adapters.map(openlab_adapters::listed).unwrap_or_default();
    for (name, address) in &listed {
        out.push((
            words::interface_item(name, *address),
            Some((*name).to_owned()),
        ));
    }
    if let Some(stored) = stored
        && !listed.iter().any(|(name, _)| *name == stored)
    {
        let title = match adapters {
            Some(_) => words::interface_missing(stored),
            None => stored.to_owned(),
        };
        out.push((title, Some(stored.to_owned())));
    }
    out
}

#[cfg(test)]
mod tests {
    use openlab_adapters::Ipv4;

    use super::*;

    #[test]
    fn the_columns_share_the_room_as_the_macs() {
        // At the least width every shared column keeps its least.
        assert_eq!(
            columns(300.0, PROTOCOL),
            (NAME_LEAST, INTERFACE_LEAST, HOST_LEAST)
        );
        // With room, the interface stops at its most; the name takes two fifths of the rest.
        let (name, interface, host) = columns(800.0, PROTOCOL);
        assert_eq!(interface, INTERFACE_MOST);
        let room = 800.0 - 16.0 - (GRIP + PORT + PROTOCOL + DELETE) - 42.0 - INTERFACE_MOST;
        assert_eq!(name, (room * 0.4).floor());
        assert_eq!(host, (room - name).floor());
    }

    #[test]
    fn the_interface_pop_up_lists_the_adapters_and_marks_a_stored_one_they_lack() {
        let automatic = (words::INTERFACE_AUTOMATIC.to_owned(), None);
        let adapters = [Adapter {
            name: "Ethernet 2".to_owned(),
            up: true,
            index: 4,
            index_v6: 0,
            ipv4: vec![Ipv4 {
                address: [10, 0, 0, 5].into(),
                prefix: 24,
            }],
        }];
        let ethernet = (
            "Ethernet 2 (10.0.0.5)".to_owned(),
            Some("Ethernet 2".to_owned()),
        );
        assert_eq!(
            interface_choices(Some("Ethernet 2"), Some(&adapters)),
            vec![automatic.clone(), ethernet.clone()]
        );
        assert_eq!(
            interface_choices(Some("en7"), Some(&adapters)),
            vec![
                automatic.clone(),
                ethernet,
                (words::interface_missing("en7"), Some("en7".to_owned())),
            ]
        );
        // Not read yet: the stored name alone, not called missing.
        assert_eq!(
            interface_choices(Some("en7"), None),
            vec![automatic, ("en7".to_owned(), Some("en7".to_owned()))]
        );
    }
}
