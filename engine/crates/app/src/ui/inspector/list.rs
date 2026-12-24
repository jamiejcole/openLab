// SPDX-License-Identifier: GPL-3.0-or-later

//! What the inspector shows for a cue list chosen in the sidebar (the list itself, not a cue in
//! it), as the macOS app's: the Basics, Triggers and Timecode tabs a QLab 5 cue list has, and for
//! a cart Basics, Triggers and Grid Size. Basics edits what a list has (name, number, notes, colour,
//! flag, load ahead, armed); what only a cue has is drawn off. The Triggers tab is the cue's own,
//! shown on a stand-in cue with the list's settings ([`lists::as_cue`]), and so are Basics' boxes,
//! colour and notes: their edits are a cue's until they are sent ([`lists::rewrite`]).
//!
//! The Timecode tab (TRG-04; QLab 5 manual p. 134): the box that has the list follow incoming
//! timecode, its kind (MTC or LTC) and source (a MIDI input, or an input patch and a channel of
//! its device), the SMPTE format with a button to the status window and the list's state, what
//! happens to cues before the first frame and when the code stops, and the freewheel time. A
//! stream whose format is not the list's is warned of under the format. Each change sends the
//! whole settings.

use eframe::egui::{self, Align, Id, Layout, Sense, TextEdit, Ui, WidgetInfo, vec2};
use openlab_core::{
    Command, CueList, CueListId, CueProperty, InputPatchId, MAX_FREEWHEEL_SECONDS,
    MAX_LOOKBACK_SECONDS, MAX_TIMECODE_CHANNEL, TimecodeFormat, TimecodeKind, TimecodeStart,
    TimecodeStop, TimecodeSync,
};

use super::{
    Chosen, Entry, basics as cue_basics, caption, entry, label, label_sized, pick_sized,
    popup_width, set, tick,
};
use crate::lists;
use crate::strings::{self, timecode as words};
use crate::timecode;
use crate::times;
use crate::ui::actions::Action;
use crate::ui::audio_inputs as inputs;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::window::{Do, GridRefusal, View};

/// The list's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Basics,
    Triggers,
    Timecode,
    /// A cart's, where a list has Timecode (QLab 5, manual p. 137).
    GridSize,
}

const PAGES: [Page; 3] = [Page::Basics, Page::Triggers, Page::Timecode];
const CART_PAGES: [Page; 3] = [Page::Basics, Page::Triggers, Page::GridSize];

impl Page {
    /// The tab beside this one; at an end this one, as a cue's.
    pub fn beside(self, cart: bool, next: bool) -> Self {
        let pages = if cart { CART_PAGES } else { PAGES };
        let now = pages.iter().position(|p| *p == self).unwrap_or(2);
        super::step(now, next)
            .and_then(|at| pages.get(at))
            .copied()
            .unwrap_or(self)
    }
}

fn title(page: Page) -> &'static str {
    match page {
        Page::Basics => strings::tab(super::Tab::Basics),
        Page::Triggers => strings::tab(super::Tab::Triggers),
        Page::Timecode => words::TAB,
        Page::GridSize => strings::GRID_TAB,
    }
}

/// What is being typed in one of the list's fields, until typing ends.
#[derive(Clone, Debug)]
pub struct Draft {
    id: Id,
    text: String,
}

/// Draws the list's inspector in `whole`: the strip, then its tab.
pub fn show(ui: &mut Ui, view: &mut View<'_>, whole: egui::Rect, list: CueListId) {
    let Some(shown) = view.doc.store.list(list) else {
        return;
    };
    let shown = shown.clone();
    let pages = if shown.is_cart() { CART_PAGES } else { PAGES };
    // The third tab is the list's or the cart's, whichever is shown.
    let page = &mut view.win.inspector.list_page;
    if !pages.contains(page) {
        *page = pages[2];
    }
    let parts: Vec<ctl::Tab<'_>> = pages
        .iter()
        .map(|p| ctl::Tab {
            title: title(*p),
            marked: false,
            off: false,
        })
        .collect();
    let at = pages
        .iter()
        .position(|p| *p == view.win.inspector.list_page);
    let (picked, room) = super::strip(ui, view, whole, &parts, at);
    if let Some(page) = picked.and_then(|i| pages.get(i)) {
        view.win.inspector.list_page = *page;
    }
    // The settings on a cue, as the edits sent and not answered yet leave them.
    let stand_in = lists::as_cue(&shown);
    let refs = [&stand_in];
    let Some(chosen) = Chosen::new(&refs) else {
        return;
    };
    if !stand_in.armed {
        disarmed(ui, view, whole);
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
        ui.set_clip_rect(room.intersect(ui.clip_rect()));
        if view.win.inspector.list_page == Page::Triggers {
            super::tab(ui, view, chosen, super::Tab::Triggers);
            return;
        }
        match view.win.inspector.list_page {
            Page::Basics => egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| basics(ui, view, &shown, chosen)),
            Page::Triggers => return,
            Page::Timecode => egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 12,
                    right: 12,
                    top: 10,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("list timecode")
                        .auto_shrink(false)
                        .show(ui, |ui| timecode_tab(ui, view, &shown));
                }),
            Page::GridSize => egui::Frame::new()
                .inner_margin(egui::Margin {
                    left: 18,
                    right: 12,
                    top: 14,
                    bottom: 8,
                })
                .show(ui, |ui| grid_tab(ui, view, &shown)),
        };
    });
}

/// The words that say a disarmed list is one, at the right of the strip beside the pop-out button, cut
/// where the tabs leave too little room.
fn disarmed(ui: &Ui, view: &View<'_>, whole: egui::Rect) {
    /// The Mac's tabs' room, and the button's with its margins.
    const TABS: f32 = 250.0;
    const POP: f32 = 34.0;
    let look = view.look;
    let line = egui::Rect::from_min_max(
        egui::pos2(
            whole.left() + super::EDGE + TABS + 8.0,
            whole.top() + super::EDGE,
        ),
        egui::pos2(
            whole.right() - super::EDGE - POP,
            whole.top() + super::EDGE + ctl::TAB_HEIGHT,
        ),
    );
    if line.width() < 16.0 {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(
        strings::LIST_DISARMED.to_owned(),
        crate::ui::theme::semibold(ctl::font(Size::Small).size),
        look.caution,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(line.width());
    let galley = ui.painter().layout_job(job);
    let rect = egui::Align2::RIGHT_CENTER.align_size_within_rect(galley.size(), line);
    ui.painter().galley(rect.min.round(), galley, look.caution);
    let response = ui.interact(rect, Id::unique("list disarmed"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, strings::LIST_DISARMED));
    response.on_hover_text(strings::LIST_DISARMED);
}

/// A field's width and size, and whether its words are centred.
#[derive(Clone, Copy)]
struct Shape {
    width: f32,
    size: Size,
    centred: bool,
}

impl Shape {
    /// A regular field, its words from the left.
    fn regular(width: f32) -> Self {
        Self {
            width,
            size: Size::Regular,
            centred: false,
        }
    }

    /// A small field of seconds, its number centred.
    fn seconds() -> Self {
        Self {
            width: SECONDS_FIELD,
            size: Size::Small,
            centred: true,
        }
    }
}

/// A one-line field over a value of the list: it shows `now`, and gives what was typed when
/// typing ends (Enter, Tab, a click elsewhere) if it changed. Esc throws the typing away.
fn field(
    ui: &mut Ui,
    view: &mut View<'_>,
    name: &str,
    list: CueListId,
    now: &str,
    Shape {
        width,
        size,
        centred,
    }: Shape,
) -> Option<String> {
    let id = Id::unique(("list field", name, list.0));
    let look = view.look;
    let mine = view
        .win
        .inspector
        .list_draft
        .as_ref()
        .filter(|d| d.id == id)
        .map(|d| d.text.clone());
    if mine.is_some() && view.win.inspector.list_end_asked {
        ui.memory_mut(|m| m.surrender_focus(id));
    }
    let mut text = mine.clone().unwrap_or_else(|| now.to_owned());
    let (rect, _) = ui.allocate_exact_size(vec2(width, size.field_height()), Sense::hover());
    let focused = ui.memory(|m| m.has_focus(id));
    if ui.is_rect_visible(rect) {
        let mut painter = ui.painter().clone();
        painter.set_opacity(1.0);
        ctl::field_bezel(&painter, rect, size, focused, &look);
    }
    let colour = ctl::ink(&look, ui.is_enabled());
    let row = ui.fonts_mut(|f| f.row_height(&ctl::font(size)));
    let inner = egui::Rect::from_min_size(
        egui::pos2(rect.left() + 6.0, rect.center().y - row / 2.0),
        vec2(rect.width() - 12.0, row),
    );
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    child.set_opacity(1.0);
    child.spacing_mut().interact_size.y = row;
    let edit = TextEdit::singleline(&mut text)
        .id(id)
        .frame(egui::Frame::NONE)
        .font(ctl::font(size))
        .text_color(colour)
        .margin(egui::Vec2::ZERO)
        .align(if centred {
            egui::Align2::CENTER_TOP
        } else {
            egui::Align2::LEFT_TOP
        })
        .desired_width(inner.width());
    let response = child.add_sized(inner.size(), edit);
    crate::ui::cue_list::select_on_tab(&response);
    let shown = text.clone();
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(egui::Role::TextInput, true, name);
        info.current_text_value = Some(shown.clone());
        info
    });
    if response.has_focus() || response.changed() {
        view.win.inspector.list_draft = Some(Draft {
            id,
            text: text.clone(),
        });
    }
    if response.lost_focus() {
        let draft = view.win.inspector.list_draft.take_if(|d| d.id == id)?;
        return (draft.text != now).then_some(draft.text);
    }
    None
}

// Basics

/// The left column's width and its labels', the right column's, as a cue's Basics.
const LEFT: f32 = 182.0;
const LEFT_LABEL: f32 = 52.0;
const RIGHT: f32 = 103.0;
const GAP: f32 = 8.0;

fn basics(ui: &mut Ui, view: &mut View<'_>, list: &CueList, chosen: Chosen<'_>) {
    let locked = view.doc.edit_locked();
    let height = ui.available_height().max(148.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        ui.allocate_ui_with_layout(vec2(LEFT, height), Layout::top_down(Align::Min), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                label(ui, LEFT_LABEL, words::LIST_NUMBER);
                ui.add_enabled_ui(!locked, |ui| {
                    let now = list.number.clone().unwrap_or_default();
                    let shape = Shape {
                        size: Size::Small,
                        ..Shape::regular(80.0)
                    };
                    let number = field(ui, view, words::LIST_NUMBER, list.id, &now, shape);
                    if let Some(text) = number {
                        let number = (!text.is_empty()).then_some(text);
                        view.edit(Command::SetCueListNumber {
                            id: list.id,
                            number,
                        });
                    }
                });
            });
            // What a list does not have here is drawn off, as QLab draws a list's.
            for name in [
                words::LIST_DURATION,
                words::LIST_PRE_WAIT,
                words::LIST_POST_WAIT,
            ] {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    label(ui, LEFT_LABEL, name);
                    off_field(ui, view, &times::precise(0.0), 80.0);
                });
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                label_sized(ui, LEFT_LABEL, strings::CONTINUE, Size::Small.height());
                ui.add_enabled_ui(false, |ui| {
                    let text = strings::continue_mode(openlab_core::ContinueMode::DoNotContinue);
                    ctl::popup(ui, text, Some(124.0), Size::Small, false, |_| {});
                });
            });
        });
        let middle = (ui.available_width() - RIGHT - GAP).max(160.0);
        ui.allocate_ui_with_layout(vec2(middle, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(middle);
            ui.spacing_mut().item_spacing.y = 2.0;
            caption(ui, words::LIST_NAME);
            ui.add_enabled_ui(!locked, |ui| {
                let typed = field(
                    ui,
                    view,
                    words::LIST_NAME,
                    list.id,
                    &list.name,
                    Shape::regular(middle),
                );
                // An empty name goes back to the list's (the engine refuses one).
                if let Some(name) = typed.filter(|n| !n.is_empty()) {
                    view.edit(Command::RenameCueList { id: list.id, name });
                }
            });
            ui.add_space(6.0);
            caption(ui, words::LIST_TARGET);
            let look = view.look;
            let galley = ctl::truncated(
                ui,
                strings::TAKES_NO_TARGET,
                Size::Small,
                middle,
                look.label_dim,
            );
            let (rect, _) = ui.allocate_exact_size(
                vec2(galley.size().x, Size::Small.line().max(14.0)),
                Sense::hover(),
            );
            ui.painter().galley(
                egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
                galley,
                look.label_dim,
            );
            ui.add_space(6.0);
            caption(ui, words::LIST_NOTES);
            let room = (ui.available_height() - GAP).max(48.0);
            ui.add_enabled_ui(!locked, |ui| {
                entry(
                    ui,
                    view,
                    chosen,
                    strings::NOTES,
                    |list| list.notes.clone(),
                    cue_basics::notes_command,
                    Entry::new(middle).tall(room),
                );
            });
        });
        ui.allocate_ui_with_layout(vec2(RIGHT, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(RIGHT);
            ui.spacing_mut().item_spacing.y = 2.0;
            let top = ui.cursor().top();
            caption(ui, words::LIST_COLOUR);
            ui.add_enabled_ui(!locked, |ui| {
                let now = chosen.same(|c| c.color);
                cue_basics::colour(ui, view, chosen, now, strings::COLOUR, |value| {
                    CueProperty::Color { value }
                });
                ui.add_space(4.0);
                if let Some(value) = tick(ui, chosen, strings::FLAGGED, |c| c.flagged) {
                    set(view, chosen, |_| CueProperty::Flagged { value });
                }
                let foot = 2.0 * Size::Small.line().max(14.0) + 4.0;
                let used = ui.cursor().top() - top;
                ui.add_space((height - GAP - used - foot).max(GAP));
                ui.spacing_mut().item_spacing.y = 4.0;
                if let Some(value) = tick(ui, chosen, strings::AUTO_LOAD, |c| c.auto_load) {
                    set(view, chosen, |_| CueProperty::AutoLoad { value });
                }
                if let Some(value) = tick(ui, chosen, strings::ARMED, |c| c.armed) {
                    set(view, chosen, |_| CueProperty::Armed { value });
                }
            });
        });
    });
}

/// A field a list does not have: its bezel and value, faint and off.
fn off_field(ui: &mut Ui, view: &View<'_>, text: &str, width: f32) {
    let look = view.look;
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, Size::Small.field_height()), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::TextInput, false, text));
    let mut painter = ui.painter().clone();
    painter.set_opacity(0.5);
    ctl::field_bezel(&painter, rect, Size::Small, false, &look);
    let galley = ctl::truncated(ui, text, Size::Small, width - 12.0, look.faint);
    painter.galley(
        egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0),
        galley,
        look.faint,
    );
}

// Grid Size

/// A grid field's width, and the room between its parts, as the Mac's.
const GRID_FIELD: f32 = 44.0;

/// A cart's Grid Size tab (CL-04): rows and columns, each a small field with its stepper and its
/// caption under it, 1 to 15. A typed size out of range is refused here with the range and the
/// field shows the cart's again; the engine refuses a size that leaves a cue off the grid, and
/// the fields keep the cart's.
fn grid_tab(ui: &mut Ui, view: &mut View<'_>, list: &CueList) {
    let Some(grid) = list.cart else {
        return;
    };
    let locked = view.doc.edit_locked();
    let look = view.look;
    // Built on a size sent and not answered yet: a second step is one more, and columns typed right
    // after rows keep them.
    let asked = (view.win.grid_asked.as_ref()).filter(|(_, id, _)| *id == list.id);
    let shown = asked.map_or(grid, |(_, _, asked)| *asked);
    ui.spacing_mut().item_spacing.y = 10.0;
    // Its words start at the fields' edge, with no label inset.
    let galley = ui.painter().layout_no_wrap(
        strings::GRID_SIZE.to_owned(),
        ctl::font(Size::Small),
        look.label,
    );
    let (title, response) = ui.allocate_exact_size(galley.size(), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, strings::GRID_SIZE));
    ui.painter().galley(title.min.round(), galley, look.label);
    let mut wanted = shown;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (part, name) in [(0, strings::GRID_ROWS), (1, strings::GRID_COLUMNS)] {
            if part == 1 {
                let galley = ctl::truncated(ui, "\u{00D7}", Size::Regular, 20.0, look.label_dim);
                let (rect, _) = ui.allocate_exact_size(
                    vec2(galley.size().x, Size::Small.field_height()),
                    Sense::hover(),
                );
                ui.painter().galley(
                    egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0),
                    galley,
                    look.label_dim,
                );
            }
            let now = if part == 0 { shown.rows } else { shown.columns };
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                let row = ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add_enabled_ui(!locked, |ui| {
                        let shape = Shape {
                            width: GRID_FIELD,
                            size: Size::Small,
                            centred: true,
                        };
                        let typed = field(ui, view, name, list.id, &now.to_string(), shape);
                        let step = ctl::stepper_sized(ui, ("cart-grid", part), name, Size::Small);
                        let mut to = None;
                        if let Some(text) = typed {
                            match text.trim().parse::<u16>().ok().filter(|n| {
                                (openlab_core::MIN_CART_SIZE..=openlab_core::MAX_CART_SIZE)
                                    .contains(n)
                            }) {
                                Some(n) => to = Some(n),
                                None => {
                                    view.win.grid_refusal = Some(GridRefusal {
                                        list: list.id,
                                        grid: Some(grid),
                                        text: strings::GRID_RANGE.to_owned(),
                                    });
                                }
                            }
                        }
                        if step != 0 {
                            let n = i32::from(now) + step;
                            to = u16::try_from(n).ok().filter(|n| {
                                (openlab_core::MIN_CART_SIZE..=openlab_core::MAX_CART_SIZE)
                                    .contains(n)
                            });
                        }
                        if let Some(n) = to {
                            if part == 0 {
                                wanted.rows = n;
                            } else {
                                wanted.columns = n;
                            }
                        }
                    });
                });
                // The caption is centred under its field and stepper, as the Mac's.
                let width = row.response.rect.width();
                let font = egui::FontId::proportional(10.0);
                let galley = ui
                    .painter()
                    .layout_no_wrap(name.to_owned(), font, look.label_dim);
                let (rect, _) =
                    ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
                let at = egui::pos2(rect.center().x - galley.size().x / 2.0, rect.top());
                ui.painter().galley(at.round(), galley, look.label_dim);
            });
        }
    });
    // Why the last size was refused, wrapped at the tab's width.
    if let Some(refusal) = view.win.grid_refusal.as_ref().filter(|r| r.list == list.id) {
        ui.add(
            egui::Label::new(
                egui::RichText::new(&refusal.text)
                    .font(ctl::font(Size::Small))
                    .color(look.red),
            )
            .wrap(),
        );
    }
    if wanted != shown {
        view.out.push(Do::CartGrid(list.id, wanted));
    }
}

// Timecode

/// The source and format pop-ups' width, and the on-start and on-stop pop-ups', as the Mac's;
/// narrower where the tab is.
const SOURCE_WIDTH: f32 = 230.0;
const RULE_WIDTH: f32 = 330.0;
/// The LTC channel pop-up's width, as the Mac's: as wide for a device of two inputs as for 64 while
/// it is not known, so nothing beside it moves.
const CHANNEL_WIDTH: f32 = 104.0;
const SECONDS_FIELD: f32 = 60.0;
const ROW_GAP: f32 = 6.0;

/// One item of the source pop-up.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    None,
    Midi(String),
    Patch(InputPatchId),
    /// The patch the list reads is no longer in the workspace.
    Gone,
}

/// The source menu: none, then the kind's sources; a source the list names that is not here
/// stays, named as missing, never replaced by another.
fn sources(view: &View<'_>, settings: &TimecodeSync) -> (Vec<(Source, String)>, Source) {
    let store = &view.doc.store;
    let mut items = vec![(Source::None, words::NO_SOURCE_ITEM.to_owned())];
    let mut chosen = Source::None;
    match settings.kind {
        TimecodeKind::Mtc => {
            let listed = store.midi_devices.as_ref().map(|d| d.inputs.as_slice());
            for name in listed.unwrap_or_default() {
                items.push((Source::Midi(name.clone()), name.clone()));
            }
            if let Some(name) = &settings.midi_device {
                chosen = Source::Midi(name.clone());
                // Before the engine has listed the inputs a stored name is not called missing.
                if !listed.unwrap_or_default().contains(name) {
                    let title = match listed {
                        None => name.clone(),
                        Some(_) => strings::input_not_connected(name),
                    };
                    items.push((chosen.clone(), title));
                }
            }
        }
        TimecodeKind::Ltc => {
            let devices = store.input_devices.as_ref().map(|d| d.devices.as_slice());
            for patch in &store.workspace().input_patches {
                let device = inputs::title(&patch.device, devices);
                items.push((
                    Source::Patch(patch.id),
                    strings::mic_patch_item(&patch.name, &device),
                ));
            }
            if let Some(id) = settings.input_patch {
                chosen = Source::Patch(id);
                if !items.iter().any(|(s, _)| *s == chosen) {
                    chosen = Source::Gone;
                    items.push((Source::Gone, words::PATCH_GONE.to_owned()));
                }
            }
        }
    }
    (items, chosen)
}

/// The inputs the LTC patch's device has here, or the most while that is not known; the list's
/// own channel is always offered.
fn channel_count(view: &View<'_>, settings: &TimecodeSync) -> u16 {
    let store = &view.doc.store;
    let patch = settings
        .input_patch
        .and_then(|id| store.workspace().input_patches.iter().find(|p| p.id == id));
    let devices = store.input_devices.as_ref().map(|d| d.devices.as_slice());
    let device = inputs::device_inputs(patch, devices);
    device
        .unwrap_or(MAX_TIMECODE_CHANNEL)
        .min(MAX_TIMECODE_CHANNEL)
        .max(settings.channel)
        .max(1)
}

/// A row's label: the small secondary words right-aligned in the labels' width, on the line of
/// the small controls beside it.
fn row_label(ui: &mut Ui, width: f32, text: &str) {
    label_sized(ui, width, text, Size::Small.height());
}

/// Small secondary words, cut with an ellipsis to `room`.
fn words_in(ui: &mut Ui, text: &str, colour: egui::Color32, room: f32) -> egui::Response {
    let galley = ctl::truncated(ui, text, Size::Small, room.max(0.0), colour);
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x, Size::Small.height()), Sense::hover());
    let at = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at.round(), galley, colour);
    let said = text.to_owned();
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &said));
    response
}

fn timecode_tab(ui: &mut Ui, view: &mut View<'_>, list: &CueList) {
    // The sources are asked for once; the engine sends changes after that.
    inputs::ask_devices(view);
    crate::ui::midi::ask_devices(view);
    let look = view.look;
    let locked = view.doc.edit_locked();
    // Built on an edit sent and not answered yet, so a second before the answer keeps the first.
    let settings = view
        .win
        .sent
        .list_timecode(view.out, list.id)
        .cloned()
        .unwrap_or_else(|| list.timecode.clone());
    let status = view.doc.store.timecode_inputs.get(&list.id).cloned();
    let mut new = settings.clone();
    let labels = [
        words::SOURCE,
        words::FORMAT,
        words::ON_START,
        words::ON_STOP,
    ]
    .iter()
    .map(|t| ctl::text_width(ui, t, Size::Small).ceil())
    .fold(0.0, f32::max);
    ui.spacing_mut().item_spacing = vec2(ROW_GAP, 10.0);
    // Each row is as high as its small controls, as the Mac's stack.
    ui.spacing_mut().interact_size.y = Size::Small.height();

    // The box and its note.
    ui.horizontal(|ui| {
        ui.add_enabled_ui(!locked, |ui| {
            let tick = if settings.sync {
                ctl::Tick::On
            } else {
                ctl::Tick::Off
            };
            if ctl::check(ui, tick, words::SYNC, Size::Small).clicked() {
                new.sync = !settings.sync;
            }
        });
        words_in(ui, words::SYNC_NOTE, look.label_dim, ui.available_width());
    });

    // Kind and source, and for LTC the channel.
    ui.horizontal(|ui| {
        row_label(ui, labels, words::SOURCE);
        ui.add_enabled_ui(!locked, |ui| {
            let kinds =
                [TimecodeKind::Mtc, TimecodeKind::Ltc].map(|k| (k, words::kind(k).to_owned()));
            let kind_width = popup_width(ui, kinds.iter().map(|(_, t)| t.as_str()), Size::Small);
            if let Some(kind) = pick_sized(
                ui,
                words::KIND,
                kind_width,
                Size::Small,
                Some(&settings.kind),
                &kinds,
            ) {
                new.kind = kind;
            }
            let (items, chosen) = sources(view, &settings);
            let channels = channel_count(view, &settings);
            let channel_items: Vec<(u16, String)> =
                (1..=channels).map(|n| (n, words::channel(n))).collect();
            let channel_width = if settings.kind == TimecodeKind::Ltc {
                CHANNEL_WIDTH + ROW_GAP
            } else {
                0.0
            };
            let room = ui.available_width() - channel_width;
            let source_width = SOURCE_WIDTH.min(room).max(80.0);
            if let Some(source) = pick_sized(
                ui,
                words::SOURCE,
                source_width,
                Size::Small,
                Some(&chosen),
                &items,
            ) {
                match source {
                    Source::None => {
                        new.midi_device = None;
                        new.input_patch = None;
                    }
                    Source::Midi(name) => new.midi_device = Some(name),
                    Source::Patch(id) => new.input_patch = Some(id),
                    Source::Gone => {}
                }
                if settings.kind == TimecodeKind::Mtc {
                    new.input_patch = settings.input_patch;
                } else {
                    new.midi_device.clone_from(&settings.midi_device);
                }
            }
            if settings.kind == TimecodeKind::Ltc {
                let w = channel_width - ROW_GAP;
                if let Some(n) = pick_sized(
                    ui,
                    words::CHANNEL,
                    w,
                    Size::Small,
                    Some(&settings.channel),
                    &channel_items,
                ) {
                    new.channel = n;
                }
            }
        });
    });

    // Format, the status window's button and the state.
    ui.horizontal(|ui| {
        row_label(ui, labels, words::FORMAT);
        let status_button = ctl::Button::new(words::SHOW_STATUS)
            .size(Size::Small)
            .bezel(ctl::Bezel::RoundRect);
        let button = status_button.fitting(ui).x;
        ui.add_enabled_ui(!locked, |ui| {
            let formats = TimecodeFormat::ALL.map(|f| (f, words::format(f).to_owned()));
            let room = ui.available_width() - button - 2.0 * ROW_GAP - 60.0;
            let w = SOURCE_WIDTH.min(room).max(80.0);
            if let Some(format) = pick_sized(
                ui,
                words::FORMAT,
                w,
                Size::Small,
                Some(&settings.format),
                &formats,
            ) {
                new.format = format;
            }
        });
        if status_button.show(ui).clicked() {
            view.out.push(Do::Act(Action::TimecodeStatus));
        }
        let mut line = timecode::state_text(status.as_ref(), &settings);
        if settings.follows()
            && status.as_ref().is_some_and(|s| s.problem.is_none())
            && timecode::has_code(status.as_ref())
        {
            line.push_str("  ");
            line.push_str(&timecode::frame_text(status.as_ref(), settings.format));
        }
        // A problem reads in the Warnings rows' caution colour, as in the status window.
        let colour = if status.as_ref().is_some_and(|s| s.problem.is_some()) && settings.follows() {
            look.caution
        } else {
            look.label_dim
        };
        words_in(ui, &line, colour, ui.available_width());
    });

    // The format the code says it has, when it is not the list's; no room taken otherwise.
    if let Some(seen) = timecode::mismatch(status.as_ref(), &settings) {
        // A line of words, not of controls: closer to the rows round it, as the Mac's.
        ui.add_space(-3.0);
        ui.horizontal(|ui| {
            ui.add_space(labels + 4.0);
            let text = format!(
                "{}{}",
                words::WARNING_MARK,
                words::mismatch(seen, settings.format)
            );
            words_in(ui, &text, look.caution, ui.available_width());
        });
        ui.add_space(-3.0);
    }

    // On start, and the lookback for its "last few seconds" choice.
    ui.horizontal(|ui| {
        row_label(ui, labels, words::ON_START);
        ui.add_enabled_ui(!locked, |ui| {
            let starts = [
                TimecodeStart::DoNotStart,
                TimecodeStart::RecentMinute,
                TimecodeStart::RecentHour,
                TimecodeStart::Lookback,
                TimecodeStart::AllEarlier,
            ]
            .map(|s| (s, words::on_start(s).to_owned()));
            let lookback = settings.on_start == TimecodeStart::Lookback;
            let tail = if lookback {
                SECONDS_FIELD + ctl::text_width(ui, words::SECONDS, Size::Small) + 3.0 * ROW_GAP
            } else {
                0.0
            };
            let w = RULE_WIDTH.min(ui.available_width() - tail).max(80.0);
            if let Some(start) = pick_sized(
                ui,
                words::ON_START,
                w,
                Size::Small,
                Some(&settings.on_start),
                &starts,
            ) {
                new.on_start = start;
            }
            if lookback {
                let text = timecode::seconds_text(settings.lookback);
                if let Some(typed) =
                    field(ui, view, words::LOOKBACK, list.id, &text, Shape::seconds())
                {
                    match timecode::parse_seconds(&typed, MAX_LOOKBACK_SECONDS) {
                        Some(v) => new.lookback = v,
                        None => view.out.push(Do::Refuse(words::lookback_refused(
                            &timecode::seconds_text(MAX_LOOKBACK_SECONDS),
                        ))),
                    }
                }
                words_in(ui, words::SECONDS, look.label_dim, 200.0);
            }
        });
    });

    // On stop, and the freewheel time.
    ui.horizontal(|ui| {
        row_label(ui, labels, words::ON_STOP);
        ui.add_enabled_ui(!locked, |ui| {
            let stops = [
                TimecodeStop::Pause,
                TimecodeStop::Stop,
                TimecodeStop::Nothing,
            ]
            .map(|s| (s, words::on_stop(s).to_owned()));
            let tail = ctl::text_width(ui, words::FREEWHEEL, Size::Small)
                + SECONDS_FIELD
                + ctl::text_width(ui, words::SECONDS, Size::Small)
                + 4.0 * ROW_GAP;
            let w = RULE_WIDTH.min(ui.available_width() - tail).max(80.0);
            if let Some(stop) = pick_sized(
                ui,
                words::ON_STOP,
                w,
                Size::Small,
                Some(&settings.on_stop),
                &stops,
            ) {
                new.on_stop = stop;
            }
            words_in(ui, words::FREEWHEEL, look.label_dim, 200.0);
            let text = timecode::seconds_text(settings.freewheel);
            if let Some(typed) = field(ui, view, words::FREEWHEEL, list.id, &text, Shape::seconds())
            {
                match timecode::parse_seconds(&typed, MAX_FREEWHEEL_SECONDS) {
                    Some(v) => new.freewheel = v,
                    None => view.out.push(Do::Refuse(words::freewheel_refused(
                        &timecode::seconds_text(MAX_FREEWHEEL_SECONDS),
                    ))),
                }
            }
            words_in(ui, words::SECONDS, look.label_dim, 200.0);
        });
    });
    if new != settings && !locked {
        view.edit(Command::SetCueListTimecode {
            id: list.id,
            timecode: new,
        });
    }
}
