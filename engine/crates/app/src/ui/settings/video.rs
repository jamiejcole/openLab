// SPDX-License-Identifier: GPL-3.0-or-later

//! Video, in three pages as the macOS app splits it: Video Outputs (the stages cues play on),
//! Output Routing (the routes their regions are shown through, each with the display it is on on
//! this computer) and Output Devices (the displays this computer has). Each is a pull-down that
//! adds a row and a note over a bordered table whose columns share the page's width. A stage's
//! size, layer, regions, warps, blends and mask are edited in the stage editor; its monitor window
//! is drawn by the stage host.

use crate::ui::theme::{Look, semibold};
use eframe::egui::{
    self, Align, Color32, Id, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
use openlab_core::protocol::{Request, RouteEntry, WireCueState};
use openlab_core::stage_link::{Display, RouteState};
use openlab_core::{
    Command, Cue, CueKind, DisplayChoice, GuideColour, OutputRoute, Partial, Region, RegionId,
    RouteId, RouteProperty, Stage, StageId,
};

use super::route_dialog::Dialog;
use super::stage_editor::name_popup;
use super::{Form, set, tell};
use crate::strings::problems::Item;
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::icons::{self, Icon};
use crate::ui::questions::Kind;
use crate::ui::warnings::labeler;
use crate::ui::window::View;

/// The page's measures, as the macOS app's: the gap between the top row's parts and between the
/// page's parts, the gap under the column titles, the table's inset and column gap, its least
/// height, and the row gap.
const TOP_GAP: f32 = 12.0;
const STACK_GAP: f32 = 10.0;
const TITLES_GAP: f32 = 4.0;
const INSET: f32 = 6.0;
const COLUMN_GAP: f32 = 5.0;
const TABLE_LEAST: f32 = 160.0;
const ROW_GAP: f32 = 6.0;
/// Under the empty line: the page's message line and the gap before it.
const FOOT_ROOM: f32 = 24.0;
/// The columns' widths; the name and the display (or destinations) share what the others leave.
const GRIP: f32 = 14.0;
const NAME: f32 = 90.0;
const ROUTE_NAME_LEAST: f32 = 74.0;
/// The name takes what is over `COMFORT_WIDE`, up to this, before the display grows on: the Mac's
/// `comfortName` and `comfortDisplay`.
const COMFORT_NAME: f32 = 90.0;
const COMFORT_WIDE: f32 = 168.0;
const SIZE: f32 = 72.0;
const WIDE_LEAST: f32 = 120.0;
const WIDE_MOST: f32 = 260.0;
const LAYOUT: f32 = 84.0;
const GUIDES: f32 = 78.0;
const EDIT: f32 = 34.0;
const MONITOR: f32 = 56.0;
const REMOVE: f32 = 16.0;
const DEVICE: f32 = 70.0;
const RESOLUTION: f32 = 100.0;
const RATE: f32 = 80.0;
/// A route's or a stage's icon and the gap after it, in its name's cell.
const ICON_ROOM: f32 = 20.0;
const ICON: f32 = 16.0;
const SWATCH: f32 = 14.0;
/// The column titles and the cells' words.
const TITLE_FONT: f32 = 11.0;

/// A column of a page's table.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Col {
    Grip,
    Name,
    Size,
    Display,
    Layout,
    Guides,
    Destinations,
    Edit,
    Monitor,
    Remove,
    Device,
    Resolution,
    Rate,
}

impl Col {
    fn width(self) -> f32 {
        match self {
            Col::Grip => GRIP,
            Col::Name => NAME,
            Col::Size => SIZE,
            Col::Display | Col::Destinations => WIDE_LEAST,
            Col::Layout => LAYOUT,
            Col::Guides => GUIDES,
            Col::Edit => EDIT,
            Col::Monitor => MONITOR,
            Col::Remove => REMOVE,
            Col::Device => DEVICE,
            Col::Resolution => RESOLUTION,
            Col::Rate => RATE,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Col::Name => words::COL_NAME,
            Col::Size | Col::Resolution => words::COL_RESOLUTION,
            Col::Display => words::COL_DISPLAY,
            Col::Layout => words::COL_LAYOUT,
            Col::Guides => words::COL_GUIDES,
            Col::Destinations => words::COL_DESTINATIONS,
            Col::Rate => words::COL_RATE,
            Col::Grip | Col::Edit | Col::Monitor | Col::Remove | Col::Device => "",
        }
    }
}

const STAGE_COLS: [Col; 7] = [
    Col::Grip,
    Col::Name,
    Col::Size,
    Col::Destinations,
    Col::Edit,
    Col::Monitor,
    Col::Remove,
];
const ROUTE_COLS: [Col; 8] = [
    Col::Grip,
    Col::Name,
    Col::Size,
    Col::Display,
    Col::Layout,
    Col::Guides,
    Col::Edit,
    Col::Remove,
];
const DEVICE_COLS: [Col; 4] = [Col::Device, Col::Name, Col::Resolution, Col::Rate];

/// Each column's left edge and width across `width`: what the fixed columns leave goes to the
/// display (or destinations) column up to `COMFORT_WIDE`, to the name up to `COMFORT_NAME`, to the
/// display up to its most, then to the name again, as the macOS app shares it.
fn fit(cols: &[Col], width: f32, least_name: f32) -> Vec<(f32, f32)> {
    let wide = cols
        .iter()
        .position(|c| matches!(c, Col::Display | Col::Destinations));
    let fixed: f32 = cols
        .iter()
        .enumerate()
        .filter(|(i, c)| **c != Col::Name && Some(*i) != wide)
        .map(|(_, c)| c.width())
        .sum();
    let gaps = COLUMN_GAP * cols.len().saturating_sub(1) as f32;
    let spare = (width - 2.0 * INSET - fixed - gaps).floor();
    let (display, name) = if wide.is_some() {
        let kept = least_name.max(COMFORT_NAME.min(spare - COMFORT_WIDE));
        let display = (spare - kept).clamp(WIDE_LEAST, WIDE_MOST);
        (display, least_name.max(spare - display))
    } else {
        (WIDE_LEAST, least_name.max(spare))
    };
    let mut x = INSET;
    cols.iter()
        .enumerate()
        .map(|(i, c)| {
            let w = if *c == Col::Name {
                name
            } else if Some(i) == wide {
                display
            } else {
                c.width()
            };
            let at = (x, w);
            x += w + COLUMN_GAP;
            at
        })
        .collect()
}

/// The parts every page shares: its top row (a pull-down, the note, and the Displays Settings
/// button on the pages about displays), the column titles, and the table, bordered, down to the
/// page's foot. The table's inside, and the columns.
struct Table {
    inner: Rect,
    columns: Vec<(f32, f32)>,
    empty_at: f32,
}

/// A page's add pull-down, drawn at the top row's start `height` high: its width.
type AddPopup<'a> = &'a mut dyn FnMut(&mut Ui, f32) -> f32;

fn page_top(
    ui: &mut Ui,
    view: &mut View<'_>,
    form: &mut Form,
    add: Option<AddPopup<'_>>,
    note: &str,
    displays_button: bool,
) {
    let look = view.look;
    let width = ui.available_width();
    let row_h = Size::Small.height();
    let mut x = 0.0;
    if let Some(add) = add {
        x = add(ui, row_h) + TOP_GAP;
    }
    let mut right = width;
    if displays_button {
        let button = Button::new(words::DISPLAYS_SETTINGS).size(Size::Small);
        let w = button.fitting(ui).x;
        right = width - w;
        let mut cell = form.cell(ui, right, w, row_h);
        super::off_elsewhere(&mut cell, view);
        let response = button
            .show(&mut cell)
            .on_hover_text(words::DISPLAYS_SETTINGS_TIP);
        if response.clicked() {
            open_displays_settings(view);
        }
        right -= TOP_GAP;
    }
    // One line, cut at its end in a narrow window, whole in its tip.
    let small = controls::font(Size::Small);
    let line = (small.size * 1.19).ceil();
    let top = form.y;
    form.y += (row_h - line) / 2.0;
    let w = (right - x).max(0.0);
    let mut cell = form.cell(ui, x, w, line);
    controls::label(&mut cell, note, small, look.label_dim, Some(w)).on_hover_text(note);
    form.y = top + row_h + STACK_GAP;
}

fn table(ui: &mut Ui, view: &View<'_>, form: &mut Form, cols: &[Col], least_name: f32) -> Table {
    let look = view.look;
    let page = ui.max_rect();
    let width = ui.available_width();
    let columns = fit(cols, width - 2.0, least_name);
    let title_h = (TITLE_FONT * 1.19).ceil();
    for (col, (x, w)) in cols.iter().zip(&columns) {
        let title = col.title();
        if title.is_empty() {
            continue;
        }
        let mut cell = form.cell(ui, x + 1.0, *w, title_h);
        controls::label(&mut cell, title, semibold(TITLE_FONT), look.label, Some(*w));
    }
    form.y += title_h + TITLES_GAP;
    // The table and the empty line under it reach the page's foot.
    let line = Size::Regular.line();
    let top = page.top() + form.y;
    let bottom = (ui.clip_rect().bottom() - line - STACK_GAP - FOOT_ROOM).max(top + TABLE_LEAST);
    let list = Rect::from_min_max(pos2(page.left(), top), pos2(page.left() + width, bottom));
    super::list_border(ui, list);
    Table {
        inner: list.shrink(1.0),
        columns,
        empty_at: bottom + STACK_GAP,
    }
}

/// The line under an empty table.
fn empty(ui: &mut Ui, view: &View<'_>, at: f32, text: &str) {
    let page = ui.max_rect();
    let rect = Rect::from_min_size(
        pos2(page.left(), at),
        vec2(page.width(), Size::Regular.line()),
    );
    let mut cell = super::part(ui, rect, ui.clip_rect());
    controls::label(
        &mut cell,
        text,
        controls::font(Size::Regular),
        view.look.label_dim,
        None,
    );
}

/// The rows of a table, each `row_h` high with any line under it, in a scroll area inside it.
/// `draw` lays out row `i` from its top and gives the height it took.
fn rows(
    ui: &mut Ui,
    table: &Table,
    salt: &str,
    count: usize,
    selected: Option<usize>,
    mut draw: impl FnMut(&mut Ui, usize, f32, &[Rect]) -> f32,
) -> Option<usize> {
    let mut inner = super::part(ui, table.inner, table.inner);
    let right = table.columns.last().map_or(0.0, |(x, w)| x + w + INSET);
    ScrollArea::both()
        .id_salt(salt)
        .auto_shrink(false)
        .show(&mut inner, |ui| {
            let origin = ui.max_rect().min;
            // Under the rows' controls, which take their own clicks.
            let under = ui.interact(
                ui.clip_rect(),
                ui.make_persistent_id("rows"),
                Sense::click(),
            );
            let pressed = under.interact_pointer_pos().filter(|_| under.clicked());
            let highlight = ui.painter().add(egui::Shape::Noop);
            let mut chosen = None;
            let mut y = INSET;
            for i in 0..count {
                let row_h = Size::Small.field_height();
                let cells: Vec<Rect> = table
                    .columns
                    .iter()
                    .map(|(x, w)| Rect::from_min_size(origin + vec2(*x, y), vec2(*w, row_h)))
                    .collect();
                let top = y;
                y += draw(ui, i, y, &cells) + ROW_GAP;
                let block = Rect::from_min_max(
                    pos2(
                        ui.clip_rect().left() + INSET / 2.0,
                        origin.y + top - ROW_GAP / 2.0,
                    ),
                    pos2(
                        ui.clip_rect().right() - INSET / 2.0,
                        origin.y + y - ROW_GAP / 2.0,
                    ),
                );
                if selected == Some(i) {
                    let fill = Look::of(ui.visuals().dark_mode).selection_behind;
                    let shape = egui::Shape::rect_filled(block, 4, fill);
                    ui.painter().set(highlight, shape);
                }
                if pressed.is_some_and(|p| block.y_range().contains(p.y)) {
                    chosen = Some(i);
                }
            }
            let size = vec2(right, y - ROW_GAP + INSET);
            ui.allocate_rect(Rect::from_min_size(origin, size), Sense::hover());
            chosen
        })
        .inner
}

/// Where the selected row is among `ids`.
fn selected_row(view: &View<'_>, mut ids: impl Iterator<Item = uuid::Uuid>) -> Option<usize> {
    let id = view.win.settings.video_row?;
    ids.position(|i| i == id)
}

/// A warning under the row of `cells`, across the table. Gives the height it added to the row.
fn warning_line(ui: &mut Ui, cells: &[Rect], text: &str, colour: Color32) -> f32 {
    let row = cells.iter().fold(Rect::NOTHING, |all, c| all.union(*c));
    let font = controls::font(Size::Small);
    let h = super::text_height(ui, text, row.width(), font.clone());
    let rect = Rect::from_min_size(row.left_bottom() + vec2(0.0, 2.0), vec2(row.width(), h));
    let mut cell = super::part(ui, rect, ui.clip_rect());
    2.0 + Form::new(&cell).words(&mut cell, 0.0, row.width(), text, font, colour)
}

/// A cell's words in the small font, one line cut at its end, whole in its tip.
fn cell_text(ui: &mut Ui, rect: Rect, text: &str, colour: Color32) {
    let line = Size::Small.line();
    let at = Rect::from_min_size(
        pos2(rect.left(), rect.center().y - line / 2.0),
        vec2(rect.width(), line),
    );
    let mut cell = super::part(ui, at, ui.clip_rect());
    controls::label(
        &mut cell,
        text,
        controls::font(Size::Small),
        colour,
        Some(rect.width()),
    )
    .on_hover_text(text);
}

/// A name typed in place, after its row's icon.
fn name_cell(
    ui: &mut Ui,
    view: &mut View<'_>,
    rect: Rect,
    icon: &'static str,
    name: &str,
    field: &str,
) -> Option<String> {
    let look = view.look;
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + ICON / 2.0, rect.center().y),
        vec2(ICON, ICON),
    );
    icons::draw(ui.painter(), icon_rect, Icon::Drawing(icon), look.label_dim);
    let at = Rect::from_min_max(pos2(rect.left() + ICON_ROOM, rect.top()), rect.max);
    let mut cell = super::part(ui, at, ui.clip_rect());
    let state = &mut view.win.settings;
    let typed = super::field_sized(
        &mut cell,
        state,
        field,
        name,
        at.width(),
        Align::Min,
        Size::Small,
    );
    typed.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
}

/// A small button in its cell.
fn small_button(ui: &mut Ui, rect: Rect, text: &str, said: &str) -> egui::Response {
    let height = Size::Small.height();
    let at = Rect::from_center_size(rect.center(), vec2(rect.width(), height));
    let mut cell = super::part(ui, at, ui.clip_rect());
    let button = Button::new(text).size(Size::Small).width(rect.width());
    let response = button.show(&mut cell);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, said));
    response
}

/// The remove button: a small cross.
fn remove_button(ui: &mut Ui, rect: Rect, said: &str) -> bool {
    let at = Rect::from_center_size(rect.center(), vec2(REMOVE, REMOVE));
    let mut cell = super::part(ui, at, ui.clip_rect());
    icons::remove(&mut cell, vec2(REMOVE, REMOVE), said).clicked()
}

/// Opens this computer's display settings.
fn open_displays_settings(view: &mut View<'_>) {
    // A unit test that types and clicks through this page presses its button too: nothing is
    // to open on the computer it runs on.
    let target = if cfg!(test) {
        None
    } else if cfg!(windows) {
        Some(("explorer", "ms-settings:display"))
    } else if cfg!(target_os = "macos") {
        Some((
            "open",
            "x-apple.systempreferences:com.apple.preference.displays",
        ))
    } else {
        None
    };
    let Some((program, argument)) = target else {
        return;
    };
    if let Err(error) = std::process::Command::new(program).arg(argument).spawn() {
        view.win.settings.problem = Some(words::displays_settings_failed(&error.to_string()));
    }
}

/// The name after the last of `names` that follows `stem` and a number.
fn next_name(stem: &str, names: &[&str]) -> String {
    words::free_name(stem, names)
}

// MARK: Video Outputs

/// What Video Outputs' pull-down adds.
enum NewStage {
    Empty,
    OnRoute(RouteId),
}

/// The add pull-down is named by what it does, not by its key, and opens when the key was
/// pressed.
fn add_key(ui: &Ui, response: &egui::Response, name: &str, title: &str, pressed: bool) {
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name);
        info.current_text_value = Some(title.to_owned());
        info
    });
    if pressed && ui.is_enabled() {
        egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(response));
    }
}

pub fn stages(ui: &mut Ui, view: &mut View<'_>) {
    let new_key = super::new_pressed(ui);
    let look = view.look;
    let doc = view.doc;
    let stages = doc.store.workspace().stages.clone();
    let routes = doc.store.workspace().routes.clone();
    let mut form = Form::new(ui);
    let mut picked = None;
    let mut add = |ui: &mut Ui, h: f32| {
        let w = controls::text_width(ui, words::NEW_STAGE_KEY, Size::Small).ceil() + 40.0;
        let mut cell = form_cell(ui, 0.0, w, h);
        let (response, chosen) = controls::popup(
            &mut cell,
            words::NEW_STAGE_KEY,
            Some(w),
            Size::Small,
            true,
            |ui| {
                let mut chosen = None;
                if ui.button(words::ADD_EMPTY_STAGE).clicked() {
                    chosen = Some(NewStage::Empty);
                }
                if !routes.is_empty() {
                    controls::menu_separator(ui);
                    ui.add_enabled(false, egui::Button::new(words::ADD_STAGE_ON_ROUTE));
                }
                for route in &routes {
                    if ui
                        .button(format!("   {}", doc.store.route_title(route)))
                        .clicked()
                    {
                        chosen = Some(NewStage::OnRoute(route.id));
                    }
                }
                if chosen.is_some() {
                    ui.close();
                }
                chosen
            },
        );
        add_key(
            ui,
            &response,
            words::NEW_STAGE,
            words::NEW_STAGE_KEY,
            new_key,
        );
        picked = chosen.flatten();
        w
    };
    page_top(
        ui,
        view,
        &mut form,
        Some(&mut add),
        words::VIDEO_NOTE_OUTPUTS,
        false,
    );
    if let Some(new) = picked {
        add_stage(view, &stages, &routes, new);
    }
    // An empty stage just added opens in its editor, as the macOS app opens it.
    if let Some(added) = view.win.settings.stage_added
        && stages.iter().any(|s| s.id == added)
    {
        view.win.settings.stage_added = None;
        view.win.settings.open_stage(added);
    }
    let table = table(ui, view, &mut form, &STAGE_COLS, NAME);
    let mut remove = None;
    let mut moved = None;
    let mut rects = Vec::new();
    let selected = selected_row(view, stages.iter().map(|s| s.id.0));
    let pressed = rows(
        ui,
        &table,
        "video stages",
        stages.len(),
        selected,
        |ui, at, _, cells| {
            let [grip, name, size, places, edit, monitor, cross] = cells else {
                return 0.0;
            };
            let Some(stage) = stages.get(at) else {
                return 0.0;
            };
            let ui = &mut controls::keyed(ui, stage.id.0);
            rects.push(grip.union(*cross));
            let id = ui.make_persistent_id(("stage grip", stage.id.0));
            let response = super::grip(ui, *grip, id, &words::drag_to_move(&stage.name));
            if let Some(to) = super::dropped_at(ui, &response, &rects, at, super::Along::Down) {
                moved = Some((stage.id, to));
            }
            let field = words::row_field(words::COL_NAME, at);
            if let Some(value) = name_cell(ui, view, *name, "video-stage", &stage.name, &field) {
                set(
                    view,
                    Command::SetStageProperty {
                        id: stage.id,
                        property: openlab_core::StageProperty::Name { value },
                    },
                );
            }
            cell_text(
                ui,
                *size,
                &words::pixel_size(stage.width, stage.height),
                look.label,
            );
            let reached = doc.store.destinations(stage);
            if reached.is_empty() {
                cell_text(ui, *places, words::NOT_ROUTED, look.label_dim);
            } else {
                cell_text(ui, *places, &reached.join(", "), look.label);
            }
            let said = words::edit_named(&stage.name);
            if small_button(ui, *edit, words::PATCH_EDIT, &said)
                .on_hover_text(&said)
                .clicked()
            {
                view.win.settings.video_row = Some(stage.id.0);
                view.win.settings.open_stage(stage.id);
            }
            // Opens the stage's monitor window, or brings it to the front, as the macOS app's.
            let said = words::monitor_of(&stage.name);
            let mut here = super::part(ui, *monitor, ui.clip_rect());
            super::off_elsewhere(&mut here, view);
            if small_button(&mut here, *monitor, words::MONITOR, &said)
                .on_hover_text(words::MONITOR_TIP)
                .clicked()
            {
                tell(
                    view,
                    Request::SetStageMonitor {
                        stage: stage.id,
                        open: true,
                    },
                );
            }
            if remove_button(ui, *cross, &words::remove_named(&stage.name)) {
                remove = Some(stage.id);
            }
            let row_h = Size::Small.field_height();
            // One whose regions go nowhere says so in its destinations instead.
            if reached.is_empty() || doc.store.shown_here(stage) {
                row_h
            } else {
                row_h + warning_line(ui, cells, words::STAGE_SHOWN_NOWHERE, look.orange)
            }
        },
    );
    if let Some(stage) = pressed.and_then(|at| stages.get(at)) {
        view.win.settings.video_row = Some(stage.id.0);
    }
    if stages.is_empty() {
        empty(ui, view, table.empty_at, words::NO_STAGES);
    }
    if let Some((id, index)) = moved {
        set(view, Command::MoveStage { id, index });
    }
    if let Some(stage) = remove.and_then(|id| stages.iter().find(|s| s.id == id)) {
        remove_stage(view, stage);
    }
}

/// A stage no cue is on goes at once; one that cues are on asks first, naming them. One a cue on it
/// is loaded or playing on is refused at once, as the engine would refuse it after the question.
fn remove_stage(view: &mut View<'_>, stage: &Stage) {
    let store = &view.doc.store;
    let id = stage.id;
    let on = |kind: &CueKind| {
        matches!(
            kind,
            CueKind::Video { stage: Some(s), .. } | CueKind::Text { stage: Some(s), .. }
                if *s == id
        )
    };
    let users: Vec<&Cue> = store
        .workspace()
        .cues()
        .filter(|cue| on(&cue.kind))
        .collect();
    let holds = |cue: &&&Cue| {
        matches!(
            store.state(cue.id).state,
            WireCueState::Loaded
                | WireCueState::PreWaiting
                | WireCueState::Running
                | WireCueState::Paused
                | WireCueState::Fading
                | WireCueState::Stopping
        )
    };
    if let Some(cue) = users.iter().find(holds) {
        let number = cue.number.clone().filter(|n| !n.is_empty());
        let cue = number.unwrap_or_else(|| crate::cues::label(store, cue).into_owned());
        view.win
            .settings
            .say(words::stage_in_use(&stage.name, &cue));
        return;
    }
    let name = labeler(store);
    let cues: Vec<String> = users.iter().map(|cue| name(Item::Cue(cue.id))).collect();
    if cues.is_empty() {
        set(view, Command::RemoveStage { id });
    } else {
        let name = stage.name.clone();
        view.win.settings.deleting = Some((id, Kind::DeleteStage { name, cues }));
    }
}

/// A cell of the top row, laid out from the page's top.
fn form_cell(ui: &mut Ui, x: f32, w: f32, h: f32) -> Ui {
    let page = ui.max_rect();
    let rect = Rect::from_min_size(page.min + vec2(x, 0.0), vec2(w, h));
    super::part(ui, rect, ui.clip_rect())
}

/// The next "Stage N": empty at 1920 x 1080, or sized as a route with one region on it.
pub fn new_stage(stages: &[Stage], route: Option<&OutputRoute>) -> Stage {
    let names: Vec<&str> = stages.iter().map(|s| s.name.as_str()).collect();
    let name = next_name(words::STAGE_NAME, &names);
    let (width, height) = route.map_or((1920, 1080), |r| (r.width, r.height));
    let mut stage = Stage::new(StageId(uuid::Uuid::new_v4()), name, width, height);
    if let Some(route) = route {
        let region = Region::whole(
            RegionId(uuid::Uuid::new_v4()),
            Some(route.id),
            width,
            height,
        );
        stage.regions.push(region);
    }
    stage
}

fn add_stage(view: &mut View<'_>, stages: &[Stage], routes: &[OutputRoute], new: NewStage) {
    let route = match new {
        NewStage::Empty => None,
        NewStage::OnRoute(route) => routes.iter().find(|r| r.id == route),
    };
    let stage = new_stage(stages, route);
    let id = stage.id;
    let index = stages.len();
    set(view, Command::AddStage { index, stage });
    view.win.settings.video_row = Some(id.0);
    // One on a route is ready to use.
    if route.is_none() {
        view.win.settings.stage_added = Some(id);
    }
}

// MARK: Output Routing

/// What Output Routing's pull-down adds: a route on a display, or on none.
enum NewRoute {
    On(Display),
    Nowhere,
}

pub fn outputs(ui: &mut Ui, view: &mut View<'_>) {
    let new_key = super::new_pressed(ui);
    let look = view.look;
    let routes = view.doc.store.workspace().routes.clone();
    let displays = view.win.settings.displays.clone().unwrap_or_default();
    let entries = view
        .win
        .settings
        .route_displays
        .as_ref()
        .map(|(r, _)| r.clone())
        .unwrap_or_default();
    let mut form = Form::new(ui);
    let mut picked = None;
    let mut add = |ui: &mut Ui, h: f32| {
        let w = controls::text_width(ui, words::NEW_ROUTE_KEY, Size::Small).ceil() + 40.0;
        let mut cell = form_cell(ui, 0.0, w, h);
        let (response, chosen) = controls::popup(
            &mut cell,
            words::NEW_ROUTE_KEY,
            Some(w),
            Size::Small,
            true,
            |ui| {
                let mut chosen = None;
                if !displays.is_empty() {
                    ui.add_enabled(false, egui::Button::new(words::ADD_ROUTE_ON));
                }
                for d in &displays {
                    let text = format!("   {}", words::display(&d.name, d.width, d.height));
                    if ui.button(text).clicked() {
                        chosen = Some(NewRoute::On(d.clone()));
                    }
                }
                if !displays.is_empty() {
                    controls::menu_separator(ui);
                }
                if ui.button(words::ADD_ROUTE_NONE).clicked() {
                    chosen = Some(NewRoute::Nowhere);
                }
                if chosen.is_some() {
                    ui.close();
                }
                chosen
            },
        );
        add_key(
            ui,
            &response,
            words::NEW_ROUTE,
            words::NEW_ROUTE_KEY,
            new_key,
        );
        picked = chosen.flatten();
        w
    };
    page_top(
        ui,
        view,
        &mut form,
        Some(&mut add),
        words::VIDEO_NOTE_ROUTING,
        true,
    );
    if let Some(new) = picked {
        add_route(view, &routes, new);
    }
    let table = table(ui, view, &mut form, &ROUTE_COLS, ROUTE_NAME_LEAST);
    let mut remove = None;
    let mut moved = None;
    let mut rects = Vec::new();
    let selected = selected_row(view, routes.iter().map(|r| r.id.0));
    let pressed = rows(
        ui,
        &table,
        "video routes",
        routes.len(),
        selected,
        |ui, at, _, cells| {
            let [grip, name, size, display, layout, guides, edit, cross] = cells else {
                return 0.0;
            };
            let Some(route) = routes.get(at) else {
                return 0.0;
            };
            let ui = &mut controls::keyed(ui, route.id.0);
            let entry = entries.iter().find(|e| e.route == route.id);
            let row_h = Size::Small.field_height();
            rects.push(grip.union(*cross));
            let id = ui.make_persistent_id(("route grip", route.id.0));
            let response = super::grip(ui, *grip, id, &words::drag_to_move(&route.name));
            if let Some(to) = super::dropped_at(ui, &response, &rects, at, super::Along::Down) {
                moved = Some((route.id, to));
            }
            let field = words::row_field(words::COL_NAME, at);
            if let Some(value) = name_cell(ui, view, *name, "video-route", &route.name, &field) {
                put(view, route.id, RouteProperty::Name { value });
            }
            cell_text(
                ui,
                *size,
                &words::pixel_size(route.width, route.height),
                look.label,
            );
            let own = own_display(view, entry);
            let displays = own.as_ref().unwrap_or(&displays);
            display_popup(ui, view, *display, at, route, entry, displays);
            layout_popup(ui, view, at, *layout, route, entry, displays);
            guides_cell(ui, view, *guides, route, entry);
            let said = words::edit_named(&route.name);
            if small_button(ui, *edit, words::PATCH_EDIT, &said)
                .on_hover_text(&said)
                .clicked()
            {
                view.win.settings.video_row = Some(route.id.0);
                view.win.settings.route_dialog =
                    Some(Dialog::new(route, entry.cloned(), displays.clone()));
            }
            if remove_button(ui, *cross, &words::remove_named(&route.name)) {
                remove = Some(route.id);
            }
            let mut height = row_h;
            // Why the route cannot be seen, under its row.
            if let Some(warning) = entry.and_then(|e| e.state.as_ref()).and_then(warning) {
                height += warning_line(ui, cells, &warning, look.orange);
            }
            height
        },
    );
    if let Some(route) = pressed.and_then(|at| routes.get(at)) {
        view.win.settings.video_row = Some(route.id.0);
    }
    if routes.is_empty() {
        empty(ui, view, table.empty_at, words::NO_ROUTES);
    }
    if let Some((id, index)) = moved {
        set(view, Command::MoveRoute { id, index });
    }
    if let Some(id) = remove {
        set(view, Command::RemoveRoute { id });
        view.win.settings.refresh();
    }
}

fn put(view: &mut View<'_>, id: RouteId, property: RouteProperty) {
    set(view, Command::SetRouteProperty { id, property });
}

/// What a route's state says to the operator; nothing for one that is fine, or that has no
/// display, which its display pop-up already shows.
fn warning(state: &RouteState) -> Option<String> {
    match state {
        RouteState::DisplayMissing { .. } => Some(words::ROUTE_DISPLAY_MISSING.to_owned()),
        RouteState::Failed { reason } => Some(words::route_failed(reason)),
        _ => None,
    }
}

/// A new route, "Output N": sized as `display` and shown on it on this computer, or 1920 x 1080
/// on none.
fn add_route(view: &mut View<'_>, routes: &[OutputRoute], new: NewRoute) {
    let names: Vec<&str> = routes.iter().map(|r| r.name.as_str()).collect();
    let name = next_name(words::ROUTE_NAME, &names);
    let id = RouteId(uuid::Uuid::new_v4());
    let (width, height) = match &new {
        NewRoute::On(d) => (d.width, d.height),
        NewRoute::Nowhere => (1920, 1080),
    };
    let route = OutputRoute::new(id, name, width, height);
    set(
        view,
        Command::AddRoute {
            index: routes.len(),
            route,
            regions: Vec::new(),
        },
    );
    view.win.settings.video_row = Some(id.0);
    if let NewRoute::On(display) = new {
        tell(
            view,
            Request::SetRouteDisplay {
                route: id,
                display: Some(display.id),
                partial: None,
            },
        );
    }
    view.win.settings.refresh();
}

/// In another computer's show, whose displays are not listed: the one the route is on there, if
/// it is connected. `None` in a show of ours.
fn own_display(view: &View<'_>, entry: Option<&RouteEntry>) -> Option<Vec<Display>> {
    let connected = |e: &&RouteEntry| !matches!(e.state, Some(RouteState::DisplayMissing { .. }));
    let chosen = entry.filter(connected).and_then(|e| e.mapping.as_ref());
    let display = chosen.map(|m| Display {
        id: m.display.clone(),
        name: m.name.clone(),
        width: m.width,
        height: m.height,
        fps: 0,
        main: false,
    });
    view.doc.is_remote().then(|| display.into_iter().collect())
}

/// The display a route is shown on on this computer: none, or one of the displays; a chosen one
/// not connected now stays listed, marked.
fn display_popup(
    ui: &mut Ui,
    view: &mut View<'_>,
    rect: Rect,
    at: usize,
    route: &OutputRoute,
    entry: Option<&RouteEntry>,
    displays: &[Display],
) {
    let now = entry.and_then(|e| e.mapping.as_ref());
    let connected = now.is_some_and(|m| displays.iter().any(|d| d.id == m.display));
    let shown = match now {
        None => words::NO_DISPLAY.to_owned(),
        Some(m) if connected => words::display(&m.name, m.width, m.height),
        Some(m) => words::display_absent(&m.name),
    };
    let mut cell = super::part(ui, rect, ui.clip_rect());
    super::off_elsewhere(&mut cell, view);
    let enabled = cell.is_enabled();
    let (response, chosen) = controls::popup(
        &mut cell,
        &shown,
        Some(rect.width()),
        Size::Small,
        false,
        |ui| {
            let mut chosen = None;
            if controls::menu_choice(ui, now.is_none(), words::NO_DISPLAY).clicked() {
                chosen = Some(None);
            }
            for d in displays {
                let on = now.is_some_and(|m| m.display == d.id);
                let words = words::display(&d.name, d.width, d.height);
                if controls::menu_choice(ui, on, &words).clicked() {
                    chosen = Some(Some(d.id.clone()));
                }
            }
            if let Some(m) = now.filter(|_| !connected)
                && controls::menu_choice(ui, true, words::display_absent(&m.name)).clicked()
            {
                chosen = Some(Some(m.display.clone()));
            }
            chosen
        },
    );
    let name = words::row_field(words::COL_DISPLAY, at);
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, &name);
        info.current_text_value = Some(shown.clone());
        info
    });
    if let Some(chosen) = chosen.flatten()
        && chosen != now.map(|m| m.display.clone())
    {
        tell(
            view,
            Request::SetRouteDisplay {
                route: route.id,
                display: chosen.clone(),
                partial: None,
            },
        );
        // A layout picked next goes with this display, also before the engine has answered.
        let listed = view.win.settings.route_displays.as_mut();
        let entry = listed.and_then(|(all, _)| all.iter_mut().find(|e| e.route == route.id));
        if let Some(entry) = entry {
            entry.mapping = displays
                .iter()
                .find(|d| Some(&d.id) == chosen.as_ref())
                .map(|d| DisplayChoice {
                    display: d.id.clone(),
                    name: d.name.clone(),
                    width: d.width,
                    height: d.height,
                    partial: None,
                });
        }
        super::route_displays(view);
    }
}

/// The layouts a route can take on its display: the whole of it, or one part of a display a
/// splitter cuts into columns and rows.
fn layout_popup(
    ui: &mut Ui,
    view: &mut View<'_>,
    at: usize,
    rect: Rect,
    route: &OutputRoute,
    entry: Option<&RouteEntry>,
    displays: &[Display],
) {
    let mapping = entry.and_then(|e| e.mapping.as_ref());
    // A layout is a part of the display the route is on: with none, or one not connected now,
    // there is nothing to lay out.
    let enabled = mapping.is_some_and(|m| displays.iter().any(|d| d.id == m.display));
    let now = mapping.and_then(|m| m.partial);
    let title = words::layout_title(now);
    let mut cell = super::part(ui, rect, ui.clip_rect());
    super::off_elsewhere(&mut cell, view);
    let inner = cell.add_enabled_ui(enabled, |ui| {
        controls::popup(ui, &title, Some(rect.width()), Size::Small, true, |ui| {
            let mut chosen = None;
            if layout_item(ui, now.is_none(), None, words::LAYOUT_FULL).clicked() {
                chosen = Some(None);
            }
            let groups: [(String, Vec<(u8, u8)>); 5] = [
                (
                    words::LAYOUT_HORIZONTAL.to_owned(),
                    (2..=4).map(|c| (c, 1)).collect(),
                ),
                (
                    words::LAYOUT_VERTICAL.to_owned(),
                    (2..=4).map(|r| (1, r)).collect(),
                ),
                (words::layout_rows(2), (2..=4).map(|c| (c, 2)).collect()),
                (words::layout_rows(3), (2..=4).map(|c| (c, 3)).collect()),
                (words::layout_rows(4), (2..=4).map(|c| (c, 4)).collect()),
            ];
            for (header, layouts) in groups {
                controls::menu_separator(ui);
                ui.add_enabled(false, egui::Button::new(header));
                for (columns, rows) in layouts {
                    let whole = (columns, rows, None);
                    let title = (
                        controls::mark_atom(Some(false)),
                        layout_icon(Some(whole)),
                        words::layout_name(columns, rows),
                    );
                    controls::submenu(ui, title, |ui| {
                        controls::menu_rows(ui);
                        for index in 0..columns * rows {
                            let part = Partial {
                                columns,
                                rows,
                                index,
                            };
                            let on = now == Some(part);
                            let icon = Some((columns, rows, Some(index)));
                            if layout_item(ui, on, icon, &words::layout_part(index)).clicked() {
                                chosen = Some(Some(part));
                            }
                        }
                    });
                }
            }
            chosen
        })
    });
    let (response, chosen) = inner.inner;
    name_popup(&response, &words::row_field(words::COL_LAYOUT, at), &title);
    let _ = response.on_hover_text(words::LAYOUT_TIP);
    if let (Some(chosen), Some(mapping)) = (chosen.flatten(), mapping)
        && chosen != now
    {
        tell(
            view,
            Request::SetRouteDisplay {
                route: route.id,
                display: Some(mapping.display.clone()),
                partial: chosen,
            },
        );
        super::route_displays(view);
    }
}

/// A layout's or a part's item: a tick for the one in use, then its picture and its name.
fn layout_item(ui: &mut Ui, on: bool, of: Option<LayoutPicture>, name: &str) -> egui::Response {
    let item = (
        controls::mark_atom(Some(on)),
        layout_icon(of),
        name.to_owned(),
    );
    ui.add(egui::Button::new(item))
}

/// A split display's columns and rows, and the part of it that is filled.
type LayoutPicture = (u8, u8, Option<u8>);

/// A small picture of a display: whole and filled, or cut into its parts.
fn layout_icon(of: Option<LayoutPicture>) -> egui::Atom<'static> {
    egui::Atom::paint(vec2(22.0, 12.0), move |ui, at| {
        let colour = at.fallback_text_color;
        let frame = Rect::from_center_size(at.rect.center() - vec2(2.0, 0.0), vec2(17.0, 11.0));
        let painter = ui.painter();
        let Some((columns, rows, part)) = of else {
            painter.rect_filled(frame, 1.5, colour);
            return;
        };
        let (columns, rows) = (columns.max(1), rows.max(1));
        let cell = frame.size() / vec2(columns.into(), rows.into());
        if let Some(part) = part {
            let at = vec2((part % columns).into(), (part / columns).into());
            painter.rect_filled(Rect::from_min_size(frame.min + cell * at, cell), 0, colour);
        }
        painter.rect_stroke(frame, 1.5, Stroke::new(1.0, colour), StrokeKind::Middle);
        let line = Stroke::new(0.75, colour);
        for c in 1..columns {
            painter.vline(frame.left() + cell.x * f32::from(c), frame.y_range(), line);
        }
        for r in 1..rows {
            painter.hline(frame.x_range(), frame.top() + cell.y * f32::from(r), line);
        }
    })
}

/// A route's guides: a box that shows them on its display, and the swatch of their colour.
fn guides_cell(
    ui: &mut Ui,
    view: &mut View<'_>,
    rect: Rect,
    route: &OutputRoute,
    entry: Option<&RouteEntry>,
) {
    let look = view.look;
    let shown = entry.is_some_and(|e| e.guides);
    let check_w = rect.width() - SWATCH - 4.0;
    let at = Rect::from_min_size(rect.min, vec2(check_w, rect.height()));
    let mut cell = super::part(ui, at, ui.clip_rect());
    super::off_elsewhere(&mut cell, view);
    let laid = cell.allocate_ui_with_layout(
        at.size(),
        egui::Layout::left_to_right(Align::Center),
        |ui| {
            let response = controls::check(
                ui,
                super::tick_of(shown),
                words::GUIDES_VISIBLE,
                Size::Small,
            )
            .on_hover_text(words::GUIDES_TIP);
            let name = words::guides_of(&route.name);
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, true, shown, &name)
            });
            if response.clicked() {
                tell(
                    view,
                    Request::SetRouteGuides {
                        routes: vec![route.id],
                        show: !shown,
                    },
                );
                super::route_displays(view);
            }
            response.rect.right()
        },
    );
    let colour = entry
        .and_then(|e| e.guide_colour)
        .or(route.guide_colour)
        .map(|GuideColour([r, g, b])| Color32::from_rgb(r, g, b));
    let swatch = Rect::from_center_size(
        pos2(laid.inner + 4.0 + SWATCH / 2.0, rect.center().y),
        vec2(SWATCH, SWATCH),
    );
    let id = Id::unique(("guide swatch", route.id.0));
    let response = ui.interact(swatch, id, Sense::click());
    let said = words::guide_colour_of(&route.name);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &said));
    let painter = ui.painter();
    let radius = SWATCH / 2.0 - 1.0;
    if let Some(colour) = colour {
        painter.circle_filled(swatch.center(), radius, colour);
    }
    painter.circle_stroke(swatch.center(), radius, Stroke::new(1.0, look.label_dim));
    let response = response.on_hover_text(words::GUIDE_COLOUR_TIP);
    controls::popover(&response).show(|ui| {
        let mut picked = colour.unwrap_or(Color32::WHITE);
        if egui::color_picker::color_picker_color32(
            ui,
            &mut picked,
            egui::color_picker::Alpha::Opaque,
        ) {
            let value = Some(GuideColour([picked.r(), picked.g(), picked.b()]));
            put(view, route.id, RouteProperty::GuideColour { value });
            super::route_displays(view);
        }
    });
}

// MARK: Output Devices

/// Output Devices: the displays this computer has, one a row: its number, name, size and refresh
/// rate.
pub fn devices(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let mut form = Form::new(ui);
    page_top(ui, view, &mut form, None, words::VIDEO_NOTE_DEVICES, true);
    let table = table(ui, view, &mut form, &DEVICE_COLS, NAME);
    let Some(displays) = view.win.settings.displays.clone() else {
        empty(ui, view, table.empty_at, words::ASKING);
        return;
    };
    rows(
        ui,
        &table,
        "video devices",
        displays.len(),
        None,
        |ui, at, _, cells| {
            let [number, name, size, rate] = cells else {
                return 0.0;
            };
            let Some(d) = displays.get(at) else {
                return 0.0;
            };
            cell_text(ui, *number, &words::device_number(at + 1), look.label);
            cell_text(ui, *name, &d.name, look.label);
            cell_text(ui, *size, &words::pixel_size(d.width, d.height), look.label);
            let rate_text = if d.fps > 0 {
                words::refresh_rate(d.fps)
            } else {
                String::new()
            };
            cell_text(ui, *rate, &rate_text, look.label);
            Size::Small.field_height()
        },
    );
    if displays.is_empty() {
        empty(ui, view, table.empty_at, words::NO_DISPLAYS_ROW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name keeps its comfortable width, the display column takes the rest up to its most,
    /// then the name what is over, as the macOS app shares the room.
    #[test]
    fn the_columns_share_the_room_as_the_macs() {
        let at = |cols: &[Col], width: f32, least: f32| fit(cols, width, least);
        let routes = at(&ROUTE_COLS, 700.0, ROUTE_NAME_LEAST);
        let fixed = GRIP + SIZE + LAYOUT + GUIDES + EDIT + REMOVE + 7.0 * COLUMN_GAP;
        let spare = (700.0 - 2.0 * INSET - fixed).floor();
        assert_eq!(
            routes[3].1,
            (spare - COMFORT_NAME).clamp(WIDE_LEAST, WIDE_MOST)
        );
        assert_eq!(routes[1].1, spare - routes[3].1);
        // Narrow: both at their least.
        let narrow = at(&ROUTE_COLS, 300.0, ROUTE_NAME_LEAST);
        assert_eq!((narrow[1].1, narrow[3].1), (ROUTE_NAME_LEAST, WIDE_LEAST));
        // With no wide column, the name takes all the rest.
        let devices = at(&DEVICE_COLS, 600.0, NAME);
        let fixed = DEVICE + RESOLUTION + RATE + 3.0 * COLUMN_GAP;
        assert_eq!(devices[1].1, (600.0 - 2.0 * INSET - fixed).floor());
        assert_eq!(devices[0].0, INSET);
    }
}
