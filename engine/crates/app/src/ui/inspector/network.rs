// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue's settings: where it sends, how often over its duration, and its message as one
//! line of text.

use eframe::egui::{self, RichText, TextEdit, Ui, vec2};
use openlab_core::protocol::TransportAction;
use openlab_core::{
    Cue, CueKind, CueProperty, NetworkFadeType, NetworkPatchId, NetworkSend, VALUE_TOKEN, X_TOKEN,
    Y_TOKEN,
};

use super::{Chosen, change, pick, set, short, typed};
use crate::cues::{self, Field};
use crate::ui::window::{Do, View};
use crate::{message, strings};

/// The rates offered, messages a second.
const RATES: [u32; 14] = [1, 2, 5, 10, 15, 20, 24, 25, 30, 48, 50, 60, 100, 120];

fn send(cue: &Cue) -> Option<&NetworkSend> {
    match &cue.kind {
        CueKind::Network { send, .. } => Some(send),
        _ => None,
    }
}

fn line(cue: &Cue) -> String {
    match &cue.kind {
        CueKind::Network { address, args, .. } => message::format(address, args),
        _ => String::new(),
    }
}

/// Why a cue's fade changes nothing it sends: its message has no place for the values.
fn misses_token(cue: &Cue) -> Option<&'static str> {
    let line = line(cue);
    match send(cue)?.fade_type {
        NetworkFadeType::Fade1d if !line.contains(VALUE_TOKEN) => Some(strings::TOKEN_1D),
        NetworkFadeType::Fade2d if !(line.contains(X_TOKEN) && line.contains(Y_TOKEN)) => {
            Some(strings::TOKEN_2D)
        }
        _ => None,
    }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let store = &view.doc.store;
    let change_send = |view: &mut View<'_>, edit: &dyn Fn(&mut NetworkSend)| {
        change(view, chosen, None, |kind| {
            if let CueKind::Network { send, .. } = kind {
                edit(send);
            }
        });
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(strings::DESTINATION);
        let none = NetworkPatchId(uuid::Uuid::nil());
        let patches = store.workspace().network_patches.iter();
        let items: Vec<_> = patches
            .map(|p| (p.id, p.name.clone()))
            .chain([(none, strings::DESTINATION_NONE.to_owned())])
            .collect();
        let now = chosen.same(|c| match c.kind {
            CueKind::Network { destination, .. } => destination,
            _ => none,
        });
        let width = (ui.available_width() - 560.0).clamp(140.0, 360.0);
        if let Some(value) = pick(ui, strings::DESTINATION, width, now.as_ref(), &items) {
            set(view, chosen, |_| CueProperty::Destination { value });
        }
        ui.add_space(6.0);
        ui.label(strings::NET_FADE);
        let timed = chosen.iter().all(|c| send(c).is_some_and(|s| s.is_timed()));
        let fades = [
            NetworkFadeType::None,
            NetworkFadeType::Fade1d,
            NetworkFadeType::Fade2d,
        ]
        .map(|f| (f, strings::network_fade(f, timed).to_owned()));
        let now = chosen.same(|c| send(c).map(|s| s.fade_type)).flatten();
        if let Some(to) = pick(ui, strings::NET_FADE, 84.0, now.as_ref(), &fades) {
            change_send(view, &|s| s.fade_type = to);
        }
        ui.label(strings::NET_AT);
        let now = chosen.same(|c| send(c).map(|s| s.fps)).flatten();
        let mut rates = RATES.to_vec();
        if let Some(now) = now.filter(|r| !RATES.contains(r)) {
            rates.push(now);
            rates.sort_unstable();
        }
        let rates: Vec<_> = rates
            .into_iter()
            .map(|r| (r, strings::per_second(r)))
            .collect();
        ui.add_enabled_ui(timed, |ui| {
            if let Some(to) = pick(ui, strings::NET_RATE, 84.0, now.as_ref(), &rates) {
                change_send(view, &|s| s.fps = to);
            }
        });
        ui.add_space(6.0);
        ui.label(strings::DURATION);
        typed(
            ui,
            view,
            chosen,
            strings::DURATION,
            |cue| Field::Duration.text(store, cue),
            |store, cue, text| Field::Duration.command(store, cue, text),
            short,
        );
        if ui.button(strings::SEND).clicked() {
            // What was being typed went when the button took the focus.
            let actions = chosen
                .iter()
                .map(|c| TransportAction::Preview { cue: c.id })
                .collect();
            view.out.push(Do::Transport(actions));
        }
    });
    ui.add_space(6.0);
    let size = vec2(
        ui.available_width() - 4.0,
        (ui.available_height() - 24.0).max(60.0),
    );
    typed(
        ui,
        view,
        chosen,
        strings::MESSAGE,
        line,
        |_, cue, text| {
            let (address, args) = message::parse(text)?;
            let commands = [
                CueProperty::Address { value: address },
                CueProperty::Args { value: args },
            ];
            let commands = commands.map(|p| cues::set(cue.id, p));
            Ok(cues::all(commands.into()))
        },
        |text| {
            TextEdit::multiline(text)
                .font(egui::TextStyle::Monospace)
                .hint_text(strings::MESSAGE_HINT)
                .desired_width(size.x)
                .min_size(size)
                .desired_rows(1)
        },
    );
    if let Some(hint) = chosen.iter().find_map(misses_token) {
        ui.label(RichText::new(hint).size(12.0).color(view.look.yellow));
    }
}
