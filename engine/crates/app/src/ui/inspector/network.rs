// SPDX-License-Identifier: GPL-3.0-or-later

//! A Network cue's Settings tab, laid out as the macOS app's: the destination row (where it sends,
//! its fade, the rate, the number type, the duration and Send), its message, beside a
//! fade what the fade needs (`network_fade`), and at the foot what to type. An OSC message is one
//! line of text; on a text or hex patch it is what was typed, sent once, and the controls of a
//! fade are off.

use eframe::egui::{self, Align, Layout, Rect, TextEdit, Ui, pos2, vec2};
use openlab_core::protocol::TransportAction;
use openlab_core::protocol::WireProblem;
use openlab_core::{
    Cue, CueKind, CueProperty, NetworkFadeType, NetworkMessageType, NetworkNumberType,
    NetworkPatchId, NetworkSend, VALUE_TOKEN, X_TOKEN, Y_TOKEN,
};

use super::geometry::within;
use super::{
    Chosen, Entry, change, entry, network_fade, notes_keys, pick, pick_ruled, popup_width, set,
    typed_in,
};
use crate::cues::{self, Field};
use crate::ui::controls::{self as ctl, Size};
use crate::ui::window::{Do, View};
use crate::{message, strings};

/// The rates the pop-up offers, messages a second; a cue's other rate (set by OSC) is one more.
const RATES: [u32; 7] = [1, 10, 20, 30, 60, 100, 120];

/// Under the tab's top, and in from its sides.
const TOP: f32 = 8.0;
const SIDE_IN: f32 = 12.0;
/// The destination row's height, and the room between its pieces.
const ROW: f32 = 24.0;
const GAP: f32 = 6.0;
/// The least the destination and the number type give way to.
const LEAST_POPUP: f32 = 60.0;
/// The foot's height, the column's width, and the message's beside a fade.
pub const FOOT: f32 = 36.0;
pub const COLUMN: f32 = 148.0;
const MESSAGE: f32 = 324.0;
const MESSAGE_SHARE: f32 = 0.28;
const DURATION_W: f32 = 80.0;

/// What stands beside the message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fade {
    /// Nothing: no fade, or cues whose fades differ.
    None,
    Curve,
    Path,
}

pub fn send(cue: &Cue) -> Option<&NetworkSend> {
    match &cue.kind {
        CueKind::Network { send, .. } => Some(send),
        _ => None,
    }
}

/// Makes the same change to how each chosen cue sends; `join` names a drag's one undo step.
pub fn change_send(
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    join: Option<String>,
    edit: impl Fn(&mut NetworkSend),
) {
    change(view, chosen, join, |kind| {
        if let CueKind::Network { send, .. } = kind {
            edit(send);
        }
    });
}

fn line(on: NetworkMessageType, cue: &Cue) -> String {
    match &cue.kind {
        CueKind::Network { send, .. } if !on.is_osc() => send.text.clone(),
        CueKind::Network { address, args, .. } => message::format(address, args),
        _ => String::new(),
    }
}

fn hint_for(on: Option<NetworkMessageType>, fade: Option<NetworkFadeType>) -> &'static str {
    match on {
        Some(NetworkMessageType::Text) => return strings::NET_HINT_TEXT,
        Some(NetworkMessageType::Hex) => return strings::NET_HINT_HEX,
        Some(NetworkMessageType::Osc) | None => {}
    }
    match fade {
        Some(NetworkFadeType::Fade1d) => strings::NET_HINT_1D,
        Some(NetworkFadeType::Fade2d) => strings::NET_HINT_2D,
        _ => strings::NET_HINT,
    }
}

/// Whether a cue's message cannot be sent as it is: no address, or no place for its fade's values;
/// text that is not ASCII, or hex that is not bytes.
fn lacking(on: NetworkMessageType, cue: &Cue) -> bool {
    let CueKind::Network { address, send, .. } = &cue.kind else {
        return false;
    };
    if !on.is_osc() {
        return send.single_message(on, address, &[]).is_err();
    }
    let line = line(on, cue);
    !address.starts_with('/')
        || match send.fade_type {
            NetworkFadeType::Fade1d => !line.contains(VALUE_TOKEN),
            NetworkFadeType::Fade2d => !line.contains(X_TOKEN) || !line.contains(Y_TOKEN),
            NetworkFadeType::None => false,
        }
}

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    // As the edits not answered yet leave the cues, so the next one builds on them.
    let cues: Vec<Cue> = chosen
        .iter()
        .map(|c| view.win.sent.cue(view.out, c).into_owned())
        .collect();
    let cues: Vec<&Cue> = cues.iter().collect();
    let Some(chosen) = Chosen::new(&cues) else {
        return;
    };
    let on = |c: &Cue| cues::message_type(view.doc.store.workspace(), c);
    let osc = chosen.iter().all(|c| on(c).is_osc());
    let fade = match chosen.same(|c| send(c).map(|s| s.fade_type)).flatten() {
        _ if !osc => Fade::None,
        Some(NetworkFadeType::Fade1d) => Fade::Curve,
        Some(NetworkFadeType::Fade2d) => Fade::Path,
        _ => Fade::None,
    };
    let whole = ui.max_rect();
    let look = view.look;
    let from = view.out.len();
    let row = Rect::from_min_max(
        whole.min + vec2(SIDE_IN, TOP),
        pos2(whole.right() - SIDE_IN, whole.top() + TOP + ROW),
    );
    let send_now = destination_row(ui, view, chosen, row);

    let rule = |ui: &Ui, rect: Rect| ui.painter().rect_filled(rect, 0, look.line);
    let top = row.bottom() + TOP;
    rule(ui, Rect::from_x_y_ranges(whole.x_range(), top..=top + 1.0));
    let foot = (whole.bottom() - FOOT).max(top + 1.0);
    let column = whole.right() - COLUMN;
    let beside = fade != Fade::None;
    let right = if beside {
        let wide = MESSAGE.min(whole.width() * MESSAGE_SHARE).floor();
        whole.left() + SIDE_IN + wide
    } else {
        whole.right() - SIDE_IN
    };
    let message = Rect::from_min_max(
        pos2(whole.left() + SIDE_IN, top + 1.0 + TOP),
        pos2(right, (foot - TOP).max(top + 1.0 + TOP + 20.0)),
    );
    message_box(ui, view, chosen, message);
    let foot_end = if beside { column } else { whole.right() };
    rule(
        ui,
        Rect::from_x_y_ranges(whole.left()..=foot_end, foot..=foot + 1.0),
    );
    let board = Rect::from_x_y_ranges(message.right() + SIDE_IN..=column, top + 1.0..=foot);
    let mut hint_end = if beside { column - 10.0 } else { right };
    match fade {
        Fade::None => {}
        Fade::Curve => {
            let side = Rect::from_x_y_ranges(column..=whole.right(), top + 1.0..=whole.bottom());
            network_fade::curve(ui, view, chosen, board, side);
        }
        Fade::Path => {
            let side = Rect::from_x_y_ranges(column..=whole.right(), top + 1.0..=whole.bottom());
            network_fade::path(ui, view, chosen, board.with_max_x(column - 1.0), side);
            let centre = whole.bottom() - FOOT / 2.0;
            hint_end = network_fade::preview(ui, view, column - 10.0, centre) - 10.0;
        }
    }
    hint(
        ui,
        view,
        chosen,
        whole.left() + SIDE_IN,
        hint_end,
        whole.bottom() - FOOT / 2.0,
    );

    // Last, so that what was being typed goes before it; refused, nothing is sent.
    let refused = view
        .out
        .iter()
        .skip(from)
        .any(|d| matches!(d, Do::Refuse(_)));
    if send_now && !refused && !view.doc.edit_locked() {
        let actions = chosen
            .iter()
            .map(|c| TransportAction::Preview {
                cue: c.id,
                audition: view.doc.store.always_audition(),
            })
            .collect();
        view.out.push(Do::Transport(actions));
    }
}

/// The row: whether Send was clicked.
fn destination_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, row: Rect) -> bool {
    let store = &view.doc.store;
    let look = view.look;
    let lead = |ui: &mut Ui, text: &str| {
        ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
    };
    let along = |ui: &mut Ui, room: Rect, layout: Layout, add: &mut dyn FnMut(&mut Ui)| {
        let builder = egui::UiBuilder::new().max_rect(room).layout(layout);
        ui.scope_builder(builder, |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            ui.spacing_mut().interact_size.y = Size::Small.height();
            add(ui);
            ui.min_rect()
        })
        .inner
    };

    let osc = (chosen.iter()).all(|c| cues::message_type(store.workspace(), c).is_osc());
    // The duration and Send stand at the row's end.
    let mut send_now = false;
    let end = along(ui, row, Layout::right_to_left(Align::Center), &mut |ui| {
        // Off for several cues, as the Mac's.
        ui.add_enabled_ui(!chosen.many(), |ui| {
            send_now = ctl::Button::new(strings::SEND).show(ui).clicked();
        });
        ui.add_enabled_ui(osc, |ui| {
            entry(
                ui,
                view,
                chosen,
                strings::DURATION,
                |cue| Field::Duration.text(store, cue),
                |store, cue, text| Field::Duration.command(store, cue, text),
                Entry::new(DURATION_W),
            );
        });
        lead(ui, strings::DURATION);
    });

    let on = |c: &Cue| cues::message_type(store.workspace(), c);
    let timed = chosen
        .iter()
        .all(|c| send(c).is_some_and(|s| s.is_timed(on(c))));
    let fades = [
        NetworkFadeType::None,
        NetworkFadeType::Fade1d,
        NetworkFadeType::Fade2d,
    ]
    .map(|f| (f, strings::network_fade(f, timed).to_owned()));
    let mut rates: Vec<u32> = chosen.iter().filter_map(|c| Some(send(c)?.fps)).collect();
    rates.extend(RATES);
    rates.sort_unstable();
    rates.dedup();
    let rates: Vec<_> = rates
        .into_iter()
        .map(|r| (r, strings::per_second(r)))
        .collect();
    let numbers = [NetworkNumberType::Floats, NetworkNumberType::Integers]
        .map(|n| (n, strings::network_numbers(n).to_owned()));
    let shows_numbers = osc
        && chosen
            .iter()
            .any(|c| send(c).is_some_and(|s| s.fade_type != NetworkFadeType::None));

    let fade_w = popup_width(ui, fades.iter().map(|f| f.1.as_str()), Size::Small);
    let rate_w = popup_width(ui, rates.iter().map(|r| r.1.as_str()), Size::Small);
    let number_full = popup_width(ui, numbers.iter().map(|n| n.1.as_str()), Size::Small);
    let words = [
        strings::DESTINATION,
        strings::NET_FADE,
        strings::NET_AT,
        strings::NET_AS,
    ];
    let words: f32 = words
        .iter()
        .map(|w| ctl::text_width(ui, w, Size::Small).ceil())
        .sum();
    let left = row.with_max_x((end.left() - GAP).max(row.left()));
    let spare = left.width() - words - fade_w - rate_w - 7.0 * GAP;
    let number_w = number_full.min((spare - LEAST_POPUP).max(LEAST_POPUP));
    let destination_w = (spare - number_w).max(LEAST_POPUP).floor();

    along(ui, left, Layout::left_to_right(Align::Center), &mut |ui| {
        ui.set_clip_rect(left.expand(4.0).intersect(ui.clip_rect()));
        lead(ui, strings::DESTINATION);
        let none = NetworkPatchId(uuid::Uuid::nil());
        let patches = store.workspace().network_patches.iter();
        let mut items: Vec<_> = patches.map(|p| (p.id, p.name.clone())).collect();
        let mut rules = Vec::new();
        if !items.is_empty() {
            rules.push(items.len());
        }
        items.push((none, strings::DESTINATION_NONE.to_owned()));
        let now = chosen.same(|c| match c.kind {
            CueKind::Network { destination, .. } => destination,
            _ => none,
        });
        // One the workspace no longer has is the last item, and chosen: it stands for itself.
        if let Some(id) = now.filter(|id| !items.iter().any(|(item, _)| item == id)) {
            rules.push(items.len());
            items.push((id, strings::DESTINATION_GONE.to_owned()));
        }
        if let Some(value) = pick_ruled(
            ui,
            strings::DESTINATION,
            destination_w,
            Size::Regular,
            now.as_ref(),
            &items,
            &rules,
        ) {
            set(view, chosen, |_| CueProperty::Destination { value });
        }
        lead(ui, strings::NET_FADE);
        let now = chosen.same(|c| send(c).map(|s| s.fade_type)).flatten();
        ui.add_enabled_ui(osc, |ui| {
            if let Some(to) = pick(ui, strings::NET_FADE, fade_w, now.as_ref(), &fades) {
                change_send(view, chosen, None, |s| s.fade_type = to);
            }
        });
        lead(ui, strings::NET_AT);
        let now = chosen.same(|c| send(c).map(|s| s.fps)).flatten();
        ui.add_enabled_ui(timed, |ui| {
            if let Some(to) = pick(ui, strings::NET_RATE, rate_w, now.as_ref(), &rates) {
                change_send(view, chosen, None, |s| s.fps = to);
            }
        });
        // Its place is kept while there is no fade, so choosing one moves nothing.
        if shows_numbers {
            lead(ui, strings::NET_AS);
            let now = chosen.same(|c| send(c).map(|s| s.number_type)).flatten();
            if let Some(to) = pick(ui, strings::NET_NUMBERS, number_w, now.as_ref(), &numbers) {
                change_send(view, chosen, None, |s| s.number_type = to);
            }
        }
    });
    send_now
}

fn message_box(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, room: Rect) {
    let store = &view.doc.store;
    let on = |c: &Cue| cues::message_type(store.workspace(), c);
    let osc = chosen.iter().all(|c| on(c).is_osc());
    within(ui, room, |ui| {
        ui.set_clip_rect(room.expand(4.0).intersect(ui.clip_rect()));
        let shown = egui::ScrollArea::vertical()
            .id_salt("network message")
            .max_height(room.height())
            .show(ui, |ui| {
                typed_in(
                    ui,
                    view,
                    chosen,
                    strings::MESSAGE,
                    |cue| line(on(cue), cue),
                    |store, cue, text| {
                        if !cues::message_type(store.workspace(), cue).is_osc() {
                            let text = text.replace("\r\n", "\n").replace('\r', "\n");
                            return Ok(cues::change(cue, |kind| {
                                if let CueKind::Network { send, .. } = kind {
                                    send.text = text;
                                }
                            }));
                        }
                        let (address, args) = message::parse(text)?;
                        let commands = [
                            CueProperty::Address { value: address },
                            CueProperty::Args { value: args },
                        ];
                        let commands = commands.map(|p| cues::set(cue.id, p));
                        Ok(cues::all(commands.into()))
                    },
                    |ui, text, id, mixed| {
                        let hint = if mixed {
                            strings::MIXED
                        } else if !osc {
                            ""
                        } else {
                            strings::MESSAGE_HINT
                        };
                        let edit = TextEdit::multiline(text)
                            .id(id)
                            .font(ctl::font(Size::Regular))
                            .hint_text(hint)
                            .margin(vec2(6.0, 3.0))
                            .desired_width(room.width())
                            .min_size(room.size())
                            .desired_rows(1);
                        notes_keys(ui, id, edit, |ui, edit| ui.add(edit))
                    },
                )
            });
        crate::ui::typing::own_scroll(ui, shown.inner.id, shown.inner_rect);
    });
}

/// What to type, at the foot, in the caution colour while a cue's message lacks what it needs.
fn hint(ui: &mut Ui, view: &View<'_>, chosen: Chosen<'_>, left: f32, right: f32, middle: f32) {
    let on = |c: &Cue| cues::message_type(view.doc.store.workspace(), c);
    let wanting = chosen.iter().find(|c| lacking(on(c), c));
    // Why a text or hex message cannot be sent, in the engine's words.
    let refused = wanting.and_then(|c| {
        let problems = view.doc.store.problems(c.id);
        let of_text = |p: &&WireProblem| matches!(p, WireProblem::NetworkTextInvalid { .. });
        let found = problems.iter().find(of_text)?;
        Some(strings::problem(found, c.kind.type_name(), &|_| {
            String::new()
        }))
    });
    let hint = match wanting {
        Some(cue) => hint_for(Some(on(cue)), send(cue).map(|s| s.fade_type)),
        None => hint_for(
            chosen.same(on),
            chosen.same(|c| send(c).map(|s| s.fade_type)).flatten(),
        ),
    };
    let text = refused.as_deref().unwrap_or(hint);
    let colour = if wanting.is_some() {
        view.look.caution
    } else {
        view.look.label_dim
    };
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        ctl::font(Size::Small),
        colour,
        (right - left).max(1.0),
    );
    job.wrap.max_rows = 2;
    let galley = ui.painter().layout_job(job);
    let rect = Rect::from_min_size(pos2(left, middle - galley.size().y / 2.0), galley.size());
    ui.painter().galley(rect.min, galley, colour);
    ui.interact(
        rect,
        ui.scope_id().with("network hint"),
        egui::Sense::hover(),
    )
    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}
