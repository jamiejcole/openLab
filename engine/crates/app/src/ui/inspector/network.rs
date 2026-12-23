// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue's settings: where it sends, how often over its duration, and its message as one
//! line of text.

use eframe::egui::{self, RichText, TextEdit, Ui, vec2};
use openlab_core::protocol::TransportAction;
use openlab_core::{
    Cue, CueKind, CueProperty, NetworkFadeType, NetworkPatchId, NetworkSend, VALUE_TOKEN, X_TOKEN,
    Y_TOKEN,
};

use super::{Chosen, change, pick, pick_sized, popup_width, set, short, typed};
use crate::cues::{self, Field};
use crate::ui::controls::{self as ctl, Size};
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
    let look = view.look;
    let lead = |ui: &mut Ui, text: &str| {
        ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
    };
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        lead(ui, strings::DESTINATION);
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
        let width = 160.0;
        if let Some(value) = pick_sized(
            ui,
            strings::DESTINATION,
            width,
            Size::Regular,
            now.as_ref(),
            &items,
        ) {
            set(view, chosen, |_| CueProperty::Destination { value });
        }
        lead(ui, strings::NET_FADE);
        let timed = chosen.iter().all(|c| send(c).is_some_and(|s| s.is_timed()));
        let fades = [
            NetworkFadeType::None,
            NetworkFadeType::Fade1d,
            NetworkFadeType::Fade2d,
        ]
        .map(|f| (f, strings::network_fade(f, timed).to_owned()));
        let now = chosen.same(|c| send(c).map(|s| s.fade_type)).flatten();
        let width = popup_width(ui, fades.iter().map(|f| f.1.as_str()), Size::Small);
        if let Some(to) = pick(ui, strings::NET_FADE, width, now.as_ref(), &fades) {
            change_send(view, &|s| s.fade_type = to);
        }
        lead(ui, strings::NET_AT);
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
        let width = popup_width(ui, rates.iter().map(|r| r.1.as_str()), Size::Small);
        ui.add_enabled_ui(timed, |ui| {
            if let Some(to) = pick(ui, strings::NET_RATE, width, now.as_ref(), &rates) {
                change_send(view, &|s| s.fps = to);
            }
        });
        // The duration and Send at the row's end.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ctl::Button::new(strings::SEND).show(ui).clicked() {
                // What was being typed went when the button took the focus.
                let actions = chosen
                    .iter()
                    .map(|c| TransportAction::Preview {
                        cue: c.id,
                        audition: false,
                    })
                    .collect();
                view.out.push(Do::Transport(actions));
            }
            typed(
                ui,
                view,
                chosen,
                strings::DURATION,
                |cue| Field::Duration.text(store, cue),
                |store, cue, text| Field::Duration.command(store, cue, text),
                |text| short(text).desired_width(80.0),
            );
            lead(ui, strings::DURATION);
        });
    });
    let hint = chosen.iter().find_map(misses_token);
    let below = if hint.is_some() {
        Size::Small.line() + 8.0
    } else {
        0.0
    };
    let size = vec2(
        ui.available_width(),
        (ui.available_height() - below).max(48.0),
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
                .font(ctl::font(Size::Regular))
                .hint_text(strings::MESSAGE_HINT)
                .margin(egui::vec2(6.0, 3.0))
                .desired_width(size.x)
                .min_size(size)
                .desired_rows(1)
        },
    );
    if let Some(hint) = hint {
        ui.label(
            RichText::new(hint)
                .font(ctl::font(Size::Small))
                .color(look.label_dim),
        );
    }
}
