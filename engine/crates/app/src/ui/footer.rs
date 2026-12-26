// SPDX-License-Identifier: GPL-3.0-or-later

//! The bottom bar, as the macOS app's: the Edit and Show switch with the Toolbox and GO area
//! toggles on the left; the cue count, an alarm for a lost audio device, an override that is on
//! and the newest notice in the middle; the warnings mark, the inspector and sidebar toggles and
//! the settings button on the right.

use crate::ui::theme::semibold;
use std::time::Duration;

use eframe::egui::{self, Align, Color32, FontId, Layout, Rect, Ui, UiBuilder, pos2, vec2};
use openlab_core::protocol::{
    DeviceState, MediaCopyReport, OutputState, SystemStatus, WireWarning,
};
use openlab_core::{AuditionOutput, AuditionRow};

use super::actions::Action;
use super::controls::{self, Bezel, Button, Segment, Size};
use super::icons::{self, Icon};
use super::settings::NetworkInput;
use super::window::View;
use crate::strings;

/// The bar's height, its room at each end and the room above and below its controls.
pub const HEIGHT: f32 = 36.0;
const END: f32 = 12.0;
/// The room between two controls of a group.
const GAP: f32 = 8.0;
/// A toggle's size.
const TOGGLE: egui::Vec2 = vec2(25.0, 20.0);
/// The size of the words in the middle.
const SMALL: f32 = 12.0;
const NOTICE_SIZE: f32 = 13.0;

/// The mark beside the words while the engine holds OSC back.
pub const INPUT_OFF_ICON: &str = "output-overridden";
/// Fewer points of words than these say nothing: they are left out.
const LEAST_WORDS: f32 = 24.0;

/// How long a notice stays, as the Mac's footer keeps one.
pub const NOTICE_FOR: f64 = 60.0;

/// A line the footer shows until a newer one, or until [`NOTICE_FOR`] has passed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
    /// What its tooltip says, as the failures of a copy.
    pub detail: Option<String>,
    pub at: f64,
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let whole = ui.max_rect();
    let left = ui.scope_builder(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(whole.left() + END, whole.top()),
                pos2(whole.right() - END, whole.bottom()),
            ))
            .layout(Layout::left_to_right(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            left_group(ui, view);
            ui.min_rect()
        },
    );
    let right = ui.scope_builder(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(left.inner.right(), whole.top()),
                pos2(whole.right() - END, whole.bottom()),
            ))
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            right_group(ui, view);
            ui.min_rect()
        },
    );
    // Centred between the two groups' centres, as an equal-centring stack places it, and never
    // over either group.
    let (l, r) = (left.inner, right.inner);
    let room = Rect::from_min_max(
        pos2(l.right() + GAP, whole.top()),
        pos2(r.left() - GAP, whole.bottom()),
    );
    if room.width() > 1.0 {
        let centre = f32::midpoint(l.center().x, r.center().x);
        let parts = middle(view);
        let widths: Vec<f32> = parts.iter().map(|p| p.width(ui)).collect();
        let widths = kept_whole(&parts, widths, room.width());
        let shown = widths.iter().filter(|w| **w > 0.0).count();
        let total = widths.iter().sum::<f32>() + GAP * shown.saturating_sub(1) as f32;
        let total = total.min(room.width());
        let x = (centre - total / 2.0).clamp(room.left(), room.right() - total);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    pos2(x, whole.top()),
                    pos2(room.right(), whole.bottom()),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        child.spacing_mut().item_spacing.x = GAP;
        child.set_clip_rect(room.intersect(ui.clip_rect()));
        for (part, width) in parts.into_iter().zip(widths) {
            part.show(&mut child, view, width);
        }
    }
}

fn left_group(ui: &mut Ui, view: &mut View<'_>) {
    let show_mode = view.doc.show_mode();
    let parts = [
        Segment::named(strings::MODE_EDIT, strings::action(Action::EditMode)),
        Segment::named(strings::MODE_SHOW, strings::action(Action::ShowMode)),
    ];
    let chosen = Some(usize::from(show_mode));
    // Another computer's Show Mode is that computer's.
    let switch = ui.add_enabled_ui(!view.doc.is_remote(), |ui| {
        controls::segments(ui, "mode-switch", &parts, chosen, Size::Regular, None)
    });
    match switch.inner {
        Some(0) if show_mode => view.act(Action::EditMode),
        Some(1) if !show_mode => view.act(Action::ShowMode),
        _ => {}
    }
    let layout = view.win.layout.clone();
    // Show Mode keeps the toolbox away, and its toggle with it.
    let toolbox = layout.toolbox && !show_mode;
    toggle(
        ui,
        view,
        "layout-toolbox",
        Action::ToggleToolbox,
        toolbox,
        !show_mode,
    );
    toggle(
        ui,
        view,
        "layout-masthead",
        Action::ToggleMasthead,
        layout.masthead,
        true,
    );
}

fn right_group(ui: &mut Ui, view: &mut View<'_>) {
    // Laid out from the right: the settings button first.
    let look = view.look;
    let settings = strings::action(Action::Settings);
    let gear = Button::icon("settings", settings)
        .bezel(Bezel::Textured)
        .width(TOGGLE.x)
        .height(TOGGLE.y)
        .show(ui)
        .on_hover_text(strings::FOOTER_SETTINGS_TIP);
    if gear.clicked() {
        view.act(Action::Settings);
    }
    let layout = view.win.layout.clone();
    let show_mode = view.doc.show_mode();
    toggle(
        ui,
        view,
        "layout-sidebar",
        Action::ToggleSidebar,
        layout.sidebar,
        true,
    );
    // In Show Mode the inspector is hidden whatever the toggle says, and its toggle is off.
    let inspector = layout.inspector && !show_mode;
    toggle(
        ui,
        view,
        "layout-inspector",
        Action::ToggleInspector,
        inspector,
        !show_mode,
    );
    let count = super::warnings::count(&view.doc.store);
    if count > 0 {
        let said = strings::warnings_count(count);
        let text = count.to_string();
        let width = 16.0 + 3.0 + text_width_of(ui, &text, &semibold(SMALL));
        let (rect, response) = ui.allocate_exact_size(vec2(width, TOGGLE.y), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, said.as_str()));
        let painter = ui.painter();
        let mark =
            Rect::from_center_size(pos2(rect.left() + 8.0, rect.center().y), vec2(16.0, 16.0));
        icons::draw(painter, mark, Icon::Drawing("status-warning"), look.caution);
        painter.text(
            pos2(rect.right(), rect.center().y),
            egui::Align2::RIGHT_CENTER,
            text,
            semibold(SMALL),
            look.caution,
        );
        if response
            .on_hover_text(strings::FOOTER_WARNINGS_TIP)
            .clicked()
        {
            view.act(Action::Warnings);
        }
    }
}

/// A button that shows or hides an area: its picture in the accent colour while the area is
/// shown, in the secondary label colour while it is hidden.
fn toggle(
    ui: &mut Ui,
    view: &mut View<'_>,
    drawing: &'static str,
    action: Action,
    on: bool,
    enabled: bool,
) {
    let look = view.look;
    let name = strings::action(action);
    let tint = if on { look.accent } else { look.dim };
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            Button::icon(drawing, name)
                .bezel(Bezel::Textured)
                .on(on)
                .tint(tint)
                .width(TOGGLE.x)
                .height(TOGGLE.y)
                .show(ui)
        })
        .inner
        .on_hover_text(strings::footer_toggle_tip(action));
    if response.clicked() {
        view.act(action);
    }
}

/// One of the things the middle says.
struct Part {
    text: String,
    colour: Color32,
    icon: Option<&'static str>,
    /// The words' face: the notice is the system's label size, the rest a point smaller, and the
    /// alarm and override are semibold.
    font: FontId,
    tip: Option<String>,
    /// A click opens the warnings.
    opens_warnings: bool,
}

/// The widths the parts are drawn at in `room`: what stands before the mark for input that is off gives
/// way to it, the first part first, so that the mark is never cut away.
fn kept_whole(parts: &[Part], mut widths: Vec<f32>, room: f32) -> Vec<f32> {
    let Some(mark) = parts.iter().position(|p| p.icon == Some(INPUT_OFF_ICON)) else {
        return widths;
    };
    for at in 0..mark {
        let before = widths.iter().take(mark).filter(|w| **w > 0.0);
        let over = before.map(|w| w + GAP).sum::<f32>() + 16.0 - room;
        if over <= 0.0 {
            break;
        }
        if let Some(width) = widths.get_mut(at) {
            let left = *width - over;
            *width = if left < LEAST_WORDS { 0.0 } else { left };
        }
    }
    widths
}

impl Part {
    /// How wide it is in full.
    fn width(&self, ui: &Ui) -> f32 {
        // The mark for input off stands alone: its words are the next part's.
        if self.icon == Some(INPUT_OFF_ICON) {
            return 16.0;
        }
        text_width_of(ui, &self.text, &self.font) + self.icon.map_or(0.0, |_| 16.0 + 4.0)
    }

    fn show(self, ui: &mut Ui, view: &mut View<'_>, width: f32) {
        let room = ui.available_width();
        if room < 8.0 || width <= 0.0 {
            return;
        }
        let width = width.min(room);
        let sense = if self.opens_warnings {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, 16.0), sense);
        let text = self.text.clone();
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
        let painter = ui.painter_at(rect);
        let mut x = rect.left();
        if let Some(drawing) = self.icon {
            let mark = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
            icons::draw(&painter, mark, Icon::Drawing(drawing), self.colour);
            x += 16.0 + 4.0;
        }
        let cell = Rect::from_min_max(pos2(x.min(rect.right()), rect.top()), rect.max);
        super::cue_list::clipped(&painter, cell, 0.0, &self.text, &self.font, self.colour);
        let response = match self.tip {
            Some(tip) => response.on_hover_text(tip),
            None => response,
        };
        if self.opens_warnings && response.clicked() {
            view.act(Action::Warnings);
        }
    }
}

/// What the middle says, left to right: the cue count, the device alarm, an override, the notice.
fn middle(view: &View<'_>) -> Vec<Part> {
    let look = view.look;
    let store = &view.doc.store;
    let workspace = store.workspace();
    // Always audition's words take the cue count's place, so that they stand whole in a narrow
    // window.
    let audition = audition_text(store);
    let mut parts = vec![Part {
        text: if let Some(words) = &audition {
            words.clone()
        } else {
            let carts = workspace.cue_lists.iter().filter(|l| l.is_cart()).count();
            strings::cue_count(
                store.index().len(),
                workspace.cue_lists.len() - carts,
                carts,
            )
        },
        // A secondary label's words, as the Mac's (FooterBar.swift:85).
        colour: if audition.is_some() {
            look.blue
        } else {
            look.label_dim
        },
        icon: None,
        font: if audition.is_some() {
            semibold(SMALL)
        } else {
            FontId::proportional(SMALL)
        },
        tip: audition.map(|words| format!("{words}\n{}", strings::FOOTER_AUDITION_TIP)),
        opens_warnings: false,
    }];
    if view.doc.is_remote() {
        let mut rights =
            strings::collab::rights(store.remote.as_ref(), view.doc.show_mode_there()).to_owned();
        if view.doc.locks_playhead() {
            rights.push_str(strings::collab::FOLLOWING);
        }
        parts.push(Part {
            text: rights,
            colour: look.label,
            icon: None,
            font: semibold(SMALL),
            tip: None,
            opens_warnings: false,
        });
    }
    // An engine that is away has its own alarm: a stale status says nothing here.
    if view.bound
        && let Some(text) = store.status.as_ref().and_then(alarm_text)
    {
        parts.push(Part {
            tip: Some(format!("{text}\n{}", strings::FOOTER_WARNINGS_TIP)),
            text,
            colour: look.red,
            icon: Some("status-alarm"),
            font: semibold(SMALL),
            opens_warnings: true,
        });
    }
    let input = NetworkInput::of(store);
    let input_off = input.sentence();
    if let Some(sentence) = input_off {
        parts.push(Part {
            text: sentence.to_owned(),
            colour: look.red,
            icon: Some(INPUT_OFF_ICON),
            font: semibold(SMALL),
            tip: Some(sentence.to_owned()),
            opens_warnings: false,
        });
    }
    // Overrides are the workspace's, kept while the engine is away.
    if let Some(words) = overrides(store) {
        parts.push(Part {
            text: words,
            colour: look.red,
            icon: None,
            font: semibold(SMALL),
            tip: input_off.map(str::to_owned),
            opens_warnings: false,
        });
    }
    // With the GO area, which says it, put away.
    if !super::masthead::shown(view)
        && let Some(list) = store.go_elsewhere(view.win.list)
    {
        parts.push(Part {
            text: strings::go_elsewhere(list),
            colour: look.caution,
            icon: None,
            font: semibold(SMALL),
            tip: Some(list.to_owned()),
            opens_warnings: false,
        });
    }
    if let Some(notice) = notice(view) {
        parts.push(Part {
            text: notice.text,
            colour: if notice.error {
                look.red
            } else {
                look.label_dim
            },
            icon: None,
            font: FontId::proportional(NOTICE_SIZE),
            tip: notice.detail,
            opens_warnings: false,
        });
    }
    parts
}

/// The most of a patch's name the words show, alone and beside the kinds that go out in the show:
/// at the least window they stand whole.
const AUDITION_NAME: usize = 24;
const AUDITION_NAME_BESIDE_KINDS: usize = 12;

/// While always audition is on: that it is, which kinds of cue go out in the show all the same, and
/// where the sound of an audition goes, with what the engine says of that patch.
pub(super) fn audition_text(store: &crate::store::Store) -> Option<String> {
    if !store.always_audition() {
        return None;
    }
    let workspace = store.workspace();
    let outputs = workspace.settings.audition;
    let kinds: Vec<AuditionRow> = (outputs.rows().into_iter())
        .filter(|row| row.in_show())
        .collect();
    // Sound alone in the show is the first choice of a new workspace: said as where it goes.
    let others = kinds
        .iter()
        .any(|r| !matches!(r, AuditionRow::Audio { .. }));
    let in_show = || {
        let words: Vec<&str> = kinds.iter().map(|r| strings::audition_kind(*r)).collect();
        words.join(", ")
    };
    let place = match outputs.audio {
        AuditionOutput::Unchanged if others => {
            return Some(strings::footer_audition_in_show(&in_show(), None));
        }
        AuditionOutput::Unchanged => strings::FOOTER_AUDITION_SHOW.to_owned(),
        AuditionOutput::None => strings::FOOTER_AUDITION_NONE.to_owned(),
        AuditionOutput::Patch(id) => {
            let patch = workspace.patches.iter().find(|p| p.id == id);
            let name = patch.map_or("", |p| p.name.as_str());
            let name = if name.is_empty() {
                strings::settings::UNTITLED_PATCH
            } else {
                name
            };
            let most = if others {
                AUDITION_NAME_BESIDE_KINDS
            } else {
                AUDITION_NAME
            };
            let name = super::warnings::middle_cut(name, most);
            let away = store.warnings.iter().any(|w| {
                matches!(w, WireWarning::Notice { code, patch, .. }
                    if code == "audition_output_missing" && *patch == Some(id))
            });
            if away {
                strings::footer_audition_away(&name)
            } else {
                name
            }
        }
    };
    Some(if others {
        strings::footer_audition_in_show(&in_show(), Some(&place))
    } else {
        strings::footer_audition(&place)
    })
}

/// The newest notice still up: the workspace's own or the window's, whichever came last.
fn notice(view: &View<'_>) -> Option<Notice> {
    let own = view.doc.notices.back().map(|text| Notice {
        text: text.clone(),
        error: false,
        detail: None,
        at: view.win.notice_at,
    });
    let newest = match (own, view.win.notice.clone()) {
        (Some(a), Some(b)) => Some(if b.at >= a.at { b } else { a }),
        (a, b) => a.or(b),
    }?;
    let left = NOTICE_FOR - (view.now - newest.at);
    (left > 0.0).then_some(newest)
}

/// When the notice shown goes, so the window is drawn again then.
pub fn wake(ui: &Ui, view: &View<'_>) {
    if let Some(notice) = notice(view) {
        let left = NOTICE_FOR - (view.now - notice.at);
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64(left.clamp(0.0, NOTICE_FOR)));
    }
}

/// The alarm for the engine's audio device, or an output device patches use, that it lost or
/// gave up on; none while all is well. The primary device comes first.
pub fn alarm_text(status: &SystemStatus) -> Option<String> {
    let named = match status.device.state {
        DeviceState::Lost => Some(strings::FOOTER_DEVICE_LOST.to_owned()),
        DeviceState::Failed => Some(strings::FOOTER_DEVICE_FAILED.to_owned()),
        _ => status
            .outputs
            .iter()
            .filter(|o| !o.primary)
            .find_map(|o| match o.state {
                OutputState::Lost => Some(strings::footer_output_lost(&o.name)),
                OutputState::Failed => Some(strings::footer_output_failed(&o.name)),
                _ => None,
            }),
    }?;
    Some(format!("{} {named}", strings::FOOTER_ALARM))
}

/// The line a finished copy into the show folder leaves in the footer: only for one the operator
/// asked for, one that left files out, or one that was stopped.
pub fn copy_notice(
    store: &crate::store::Store,
    report: &MediaCopyReport,
    at: f64,
) -> Option<Notice> {
    if !(report.on_demand || report.failed_count > 0 || report.cancelled) {
        return None;
    }
    let text = if report.cancelled {
        strings::COPY_NOTICE_STOPPED.to_owned()
    } else {
        strings::copy_notice(
            report.copied,
            report.reused + report.in_folder,
            report.failed_count,
        )
    };
    let mut lines: Vec<String> = report
        .failed
        .iter()
        .map(|f| {
            let cue = store.cue(f.cue).map_or_else(
                || strings::COPY_NOTICE_CUE_GONE.to_owned(),
                |c| match c.number.as_deref() {
                    Some(n) if !n.is_empty() => n.to_owned(),
                    _ => crate::cues::label(store, c).into_owned(),
                },
            );
            let file = f.file.rsplit(['/', '\\']).next().unwrap_or(&f.file);
            strings::copy_failure(&cue, file, f.reason)
        })
        .collect();
    let unlisted = report
        .failed_count
        .saturating_sub(report.failed.len() as u64);
    if unlisted > 0 {
        lines.push(strings::copy_more(unlisted));
    }
    Some(Notice {
        text,
        error: report.failed_count > 0 || report.cancelled,
        detail: (!lines.is_empty()).then(|| lines.join("\n")),
        at,
    })
}

/// What the footer says while an override is on.
fn overrides(store: &crate::store::Store) -> Option<String> {
    let status = store.status.as_ref()?;
    let midi = &status.midi_overrides;
    let output = status.network_output_disabled
        || status.timecode_output_disabled
        || midi.voice_output_disabled
        || midi.msc_output_disabled
        || midi.sysex_output_disabled;
    // The remotes' first: a narrow window cuts the end.
    let [external, local] = NetworkInput::of(store).phrases();
    let words = [
        external,
        local,
        output.then_some(strings::FOOTER_OUTPUT_OVERRIDE),
        midi.any_input_disabled()
            .then_some(strings::FOOTER_INPUT_OVERRIDE),
        status
            .timecode_input_disabled
            .then_some(strings::FOOTER_TIMECODE_INPUT_OVERRIDE),
    ];
    let words: Vec<&str> = words.into_iter().flatten().collect();
    (!words.is_empty()).then(|| words.join(" \u{b7} "))
}

/// What entering Show Mode says while input is off: said, never asked.
pub(super) fn input_off_notice(store: &crate::store::Store, at: f64) -> Option<Notice> {
    let text = NetworkInput::of(store).sentence()?.to_owned();
    Some(Notice {
        detail: Some(text.clone()),
        text,
        error: true,
        at,
    })
}

fn text_width_of(ui: &Ui, text: &str, font: &FontId) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
        .ceil()
}
