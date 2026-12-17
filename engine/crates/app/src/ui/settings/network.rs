// SPDX-License-Identifier: GPL-3.0-or-later

//! Network Outputs: the destinations Network cues send to. A destination a cue uses is not
//! removed; the engine says so.

use eframe::egui::{ComboBox, Grid, Ui};
use openlab_core::{Command, NetworkPatch, NetworkPatchId, NetworkPatchProperty, NetworkProtocol};

use super::{note, set};
use crate::strings::settings as words;
use crate::ui::window::View;

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    note(ui, view, words::NETWORK_NOTE);
    let patches = view.doc.store.workspace().network_patches.clone();
    let mut remove = None;
    Grid::new("network patches")
        .num_columns(6)
        .striped(true)
        .show(ui, |ui| {
            for title in [
                words::COL_NAME,
                words::COL_HOST,
                words::COL_PORT,
                words::COL_PROTOCOL,
                words::COL_INTERFACE,
            ] {
                ui.label(title);
            }
            ui.end_row();
            for (at, patch) in patches.iter().enumerate() {
                row(ui, view, at, patch);
                if ui.button(words::REMOVE).clicked() {
                    remove = Some(patch.id);
                }
                ui.end_row();
            }
        });
    if let Some(id) = remove {
        set(
            view,
            Command::RemoveNetworkPatch {
                id,
                even_if_used: false,
            },
        );
    }
    if ui.button(words::NEW_DESTINATION).clicked() {
        let names: Vec<&str> = patches.iter().map(|p| p.name.as_str()).collect();
        let patch = NetworkPatch {
            id: NetworkPatchId(uuid::Uuid::new_v4()),
            name: words::free_name(words::NETWORK_NAME, &names),
            host: "127.0.0.1".to_owned(),
            port: 53000,
            protocol: NetworkProtocol::Udp,
            interface: None,
        };
        let index = patches.len();
        set(view, Command::AddNetworkPatch { index, patch });
    }
}

fn row(ui: &mut Ui, view: &mut View<'_>, at: usize, patch: &NetworkPatch) {
    let id = patch.id;
    let put = |view: &mut View<'_>, property| {
        set(view, Command::SetNetworkPatchProperty { id, property });
    };
    let state = &mut view.win.settings;
    if let Some(value) = super::text(
        ui,
        state,
        &words::row_field(words::COL_NAME, at),
        &patch.name,
        120.0,
    ) {
        put(view, NetworkPatchProperty::Name { value });
    }
    let state = &mut view.win.settings;
    if let Some(value) = super::text(
        ui,
        state,
        &words::row_field(words::COL_HOST, at),
        &patch.host,
        140.0,
    ) {
        put(
            view,
            NetworkPatchProperty::Host {
                value: value.trim().to_owned(),
            },
        );
    }
    let port = f64::from(patch.port);
    if let Some(value) = super::number(
        ui,
        view,
        &words::row_field(words::COL_PORT, at),
        port,
        1.0..=65535.0,
        60.0,
    ) {
        put(
            view,
            NetworkPatchProperty::Port {
                value: value as u16,
            },
        );
    }
    let mut protocol = patch.protocol;
    ComboBox::from_id_salt(("protocol", at))
        .selected_text(words::protocol(protocol))
        .width(70.0)
        .show_ui(ui, |ui| {
            for value in [NetworkProtocol::Udp, NetworkProtocol::Tcp] {
                ui.selectable_value(&mut protocol, value, words::protocol(value));
            }
        });
    if protocol != patch.protocol {
        put(view, NetworkPatchProperty::Protocol { value: protocol });
    }
    let shown = patch.interface.clone().unwrap_or_default();
    let state = &mut view.win.settings;
    if let Some(value) = super::text(
        ui,
        state,
        &words::row_field(words::COL_INTERFACE, at),
        &shown,
        90.0,
    ) {
        let value = Some(value.trim().to_owned()).filter(|v| !v.is_empty());
        put(view, NetworkPatchProperty::Interface { value });
    }
}
