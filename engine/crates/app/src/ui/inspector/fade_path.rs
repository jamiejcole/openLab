// SPDX-License-Identifier: GPL-3.0-or-later

//! A Fade's Path mode, in its Geometry tab: on the left what the path moves and the Fade's
//! duration; where the values and the picture are otherwise, the two axes when they are chosen
//! one by one, the path's canvas with its tools, and the path's settings. What is shown and
//! edited is the path as the edits not answered yet leave it: each edit of its points sends all
//! of them.

use eframe::egui::{self, Rect, Role, ScrollArea, Sense, Ui, WidgetInfo, pos2, vec2};
use openlab_core::{Command, Cue, CueId, CueKind, FadePath, MAX_PATH_VALUE, Pair};

use super::{Chosen, Entry, entry, geometry as picture, pick, pick_sized, tick};
use crate::cues::{self, Field};
use crate::fade_path::{self as rules, Change, Moves};
use crate::strings;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::icons::{self, Icon};

use crate::ui::path_canvas::{Canvas as Drawing, Made, TOOLS_W, Tool};
use crate::ui::theme::{self, Look};
use crate::ui::window::{Do, View};

/// The columns' widths, as the macOS app's: the two axes', and the path's settings.
const AXES_W: f32 = 172.0;
const SETTINGS_W: f32 = 148.0;
/// The least room the canvas is given.
const LEAST_CANVAS: f32 = 120.0;
/// Under a column's top.
const TOP: f32 = 12.0;
/// The tools' buttons: their size and the room between them; a short canvas squeezes them so far.
const TOOL: egui::Vec2 = vec2(34.0, 17.0);
const TOOL_GAP: f32 = 3.0;
const LEAST_TOOL: f32 = 16.0;
const HELP: f32 = 24.0;
const TOOL_ON: egui::Color32 = egui::Color32::from_rgb(22, 124, 226);
const TOOL_OFF: egui::Color32 = egui::Color32::from_rgb(51, 51, 51);
/// A field's height.
const FIELD_H: f32 = 22.0;
/// Each step of the zoom buttons.
const ZOOM: f64 = 1.25;

/// The canvas, and whether "Chosen values" was picked, for the Fade shown last.
#[derive(Debug, Default)]
pub struct Canvas {
    canvas: Drawing,
    /// The cue or cues shown, whose points are the ones chosen.
    cues: Option<u128>,
    by_axis: bool,
}

impl Canvas {
    pub fn select_all(&mut self) -> bool {
        self.canvas.select_all()
    }

    pub fn frame_ended(&mut self) {
        self.canvas.frame_ended();
    }

    /// Another cue shown has none of the last one's points chosen, and a drag begun on the last
    /// one is over.
    fn show_cue(&mut self, cues: u128) {
        if self.cues.replace(cues) != Some(cues) {
            self.by_axis = false;
            self.canvas.forget();
        }
    }
}

/// Whether the cue is a Fade that follows its path, as the edits sent leave it.
pub fn follows(view: &View<'_>, cue: &Cue) -> bool {
    rules::on(&view.win.sent.cue(view.out, cue).kind)
}

/// Changes the path of each cue of `ids`, from what the edits before this one leave of it, as
/// one undo step. What was being typed goes first.
fn edit(view: &mut View<'_>, ids: &[CueId], join: Option<String>, apply: impl Fn(&mut FadePath)) {
    end_typing(view);
    let commands = shown(view, ids)
        .iter()
        .filter_map(|cue| cues::change(cue, |kind| rules::update(kind, &apply)))
        .collect();
    if let Some(command) = cues::all(commands) {
        view.out.push(Do::Edit(command, join));
    }
}

/// The cues of `ids` as the edits sent leave them.
fn shown(view: &View<'_>, ids: &[CueId]) -> Vec<Cue> {
    let cues = ids.iter().filter_map(|id| view.doc.store.cue(*id));
    cues.map(|cue| view.win.sent.cue(view.out, cue).into_owned())
        .collect()
}

fn end_typing(view: &mut View<'_>) {
    if let Some(draft) = view.win.inspector.draft.take() {
        super::send(view, draft);
    }
}

/// The Curve and Path switch, over both modes.
pub fn switch(ui: &mut Ui, view: &mut View<'_>, id: CueId, on: bool) {
    let parts = [
        ctl::Segment::named(strings::FADE_CURVE, strings::FADE_ALONG_CURVE),
        ctl::Segment::named(strings::FADE_PATH, strings::FADE_ALONG_PATH),
    ];
    let at = Some(usize::from(on));
    let salt = "fade curve or path";
    if let Some(to) = ctl::segments(ui, salt, &parts, at, Size::Small, Some(76.0))
        && (to == 1) != on
    {
        edit(view, &[id], None, |path| path.on = to == 1);
    }
}

fn lead(ui: &mut Ui, text: &str) {
    let look = Look::from(ui);
    ctl::label(ui, text, ctl::font(Size::Small), look.label_dim, None);
}

/// The left column's rows under the switch: what the path moves, and the duration.
pub fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let cue = chosen.first();
    let Some(path) = rules::of(&cue.kind) else {
        return;
    };
    view.win.inspector.path.show_cue(chosen.key);
    ui.spacing_mut().interact_size.y = Size::Small.height();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        lead(ui, strings::PATH_MOVES);
        let items = Moves::ALL.map(|m| (m, strings::path_moves(m).to_owned()));
        let width = ctl::popup_width(ui, &items.each_ref().map(|i| i.1.as_str()), Size::Small);
        let now = if view.win.inspector.path.by_axis {
            Moves::Chosen
        } else {
            Moves::of(&path)
        };
        if let Some(to) = pick(ui, strings::PATH_MOVES, width, Some(&now), &items) {
            use openlab_core::PathAxis::{None as Nothing, TranslationX, TranslationY};
            view.win.inspector.path.by_axis = to == Moves::Chosen;
            match to {
                Moves::Nothing => edit(view, &[cue.id], None, |p| (p.x, p.y) = (Nothing, Nothing)),
                Moves::Position => {
                    edit(view, &[cue.id], None, |p| {
                        (p.x, p.y) = (TranslationX, TranslationY);
                    });
                }
                // The axes' own pop-ups come up with what the axes are now.
                Moves::Chosen => {}
            }
        }
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        lead(ui, strings::DURATION);
        let store = &view.doc.store;
        entry(
            ui,
            view,
            chosen,
            strings::DURATION,
            |cue| Field::Duration.text(store, cue),
            |store, cue, text| Field::Duration.command(store, cue, text),
            Entry::new(90.0).small().right().high(FIELD_H),
        );
    });
}

/// Everything right of the left column, in `whole`.
pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, whole: Rect) {
    let cue = chosen.first();
    let Some(path) = rules::of(&cue.kind) else {
        return;
    };
    view.win.inspector.path.show_cue(chosen.key);
    let by_axis = view.win.inspector.path.by_axis || Moves::of(&path) == Moves::Chosen;
    let free = !view.doc.show_mode();
    let line = Look::from(ui).line;
    let from = whole.left() + if by_axis { AXES_W } else { 0.0 };
    let to = (whole.right() - SETTINGS_W - 1.0).max(from + LEAST_CANVAS);
    let column = |from: f32, to: f32| Rect::from_x_y_ranges(from..=to, whole.y_range());
    if by_axis {
        ui.painter().rect_filled(column(from - 1.0, from), 0, line);
        ui.add_enabled_ui(free, |ui| {
            axes(ui, view, chosen, column(whole.left(), from - 1.0));
        });
    }
    ui.painter().rect_filled(column(to, to + 1.0), 0, line);
    ui.add_enabled_ui(free, |ui| {
        settings(ui, view, chosen, column(to + 1.0, to + 1.0 + SETTINGS_W));
    });
    canvas(ui, view, chosen, column(from, to));
}

/// A Network cue's 2D path: the canvas in `board`, the settings down `column`.
pub fn network(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, board: Rect, column: Rect) {
    view.win.inspector.path.show_cue(chosen.key);
    let free = !view.doc.show_mode();
    ui.add_enabled_ui(free, |ui| settings(ui, view, chosen, column));
    canvas(ui, view, chosen, board);
}

/// The two values the path moves, chosen one by one.
fn axes(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, column: Rect) {
    let cue = chosen.first();
    let Some(path) = rules::of(&cue.kind) else {
        return;
    };
    let items = rules::AXES.map(|a| (a, strings::path_axis(a).to_owned()));
    let room = Rect::from_min_max(column.min + vec2(TOP, TOP), column.max);
    picture::within(ui, room, |ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        ui.spacing_mut().interact_size.y = Size::Small.height();
        lead(ui, strings::PATH_CHOSEN);
        for (is_x, name, now) in [
            (true, strings::PATH_X_AXIS, path.x),
            (false, strings::PATH_Y_AXIS, path.y),
        ] {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                lead(ui, name);
                if let Some(to) = pick(ui, name, 96.0, Some(&now), &items) {
                    edit(view, &[cue.id], None, |p| {
                        *(if is_x { &mut p.x } else { &mut p.y }) = to;
                    });
                }
            });
        }
    });
}

type Typed = Result<Option<Command>, &'static str>;

fn number(text: &str) -> Option<f64> {
    text.trim().parse().ok().filter(|v: &f64| v.is_finite())
}

/// The edit that sets one part of a cue's path.
fn part(cue: &Cue, set: impl FnOnce(&mut FadePath)) -> Option<Command> {
    cues::change(cue, |kind| rules::update(kind, set))
}

fn size_typed(cue: &Cue, text: &str, wide: bool) -> Typed {
    let value = number(text).filter(|v| (1.0..=MAX_PATH_VALUE).contains(v));
    let value = value.ok_or(strings::PATH_BAD_SIZE)?;
    Ok(part(cue, |p| {
        *(if wide { &mut p.width } else { &mut p.height }) = value;
    }))
}

fn merge_typed(cue: &Cue, text: &str) -> Typed {
    let value = number(text).filter(|v| (0.0..=100.0).contains(v));
    let value = value.ok_or(strings::PATH_BAD_MERGE)?;
    Ok(part(cue, |p| p.merge = value / 100.0))
}

fn merge_text(path: &FadePath) -> String {
    if path.followable() {
        crate::geometry::number((path.merge * 100.0).round())
    } else {
        strings::PATH_NO_MERGE.to_owned()
    }
}

/// The path's settings: the canvas's box, the merge, how the path is followed, and at the foot
/// the zoom and the reset. A Network cue's has no merge, and how its path is followed stands at
/// the foot. They scroll in a short tab.
fn settings(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, column: Rect) {
    let ids = ids(chosen);
    let network = matches!(chosen.first().kind, CueKind::Network { .. });
    let high = if network {
        2.0 * Size::Small.check() + 6.0 + 8.0 + FOOT
    } else {
        FOOT
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
        ui.set_clip_rect(column.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .id_salt("fade path settings")
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.set_width(SETTINGS_W);
                let top = ui.max_rect().min;
                let room = Rect::from_min_size(
                    top + vec2(8.0, TOP),
                    vec2(SETTINGS_W - 8.0, column.height() - TOP),
                );
                let under = picture::within(ui, room, |ui| {
                    settings_rows(ui, view, chosen);
                    ui.min_rect().bottom()
                });
                let foot = (top.y + column.height() - 10.0 - high).max(under + 8.0);
                let foot =
                    Rect::from_min_size(pos2(top.x + 10.0, foot), vec2(SETTINGS_W - 20.0, high));
                if network {
                    let checks = foot.with_max_y(foot.bottom() - FOOT - 8.0);
                    picture::within(ui, checks, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.spacing_mut().interact_size.y = Size::Small.check();
                        ticks(ui, view, chosen);
                    });
                }
                settings_foot(ui, view, &ids, foot.with_min_y(foot.bottom() - FOOT));
                // Clear of the column's foot.
                let whole = Rect::from_min_max(top, foot.max + vec2(0.0, 10.0));
                ui.expand_to_include_rect(whole);
            });
    });
}

/// Rounded and Repeat.
fn ticks(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let read =
        |which: fn(&FadePath) -> bool| move |c: &Cue| rules::of(&c.kind).is_some_and(|p| which(&p));
    if let Some(on) = tick(ui, chosen, strings::PATH_SMOOTH, read(|p| p.smooth)) {
        edit(view, &ids(chosen), None, |p| p.smooth = on);
    }
    if let Some(on) = tick(ui, chosen, strings::PATH_LOOP, read(|p| p.looped)) {
        edit(view, &ids(chosen), None, |p| p.looped = on);
    }
}

fn ids(chosen: Chosen<'_>) -> Vec<CueId> {
    chosen.iter().map(|c| c.id).collect()
}

/// The foot's glyphs.
const FOOT: f32 = 15.0;

fn settings_foot(ui: &mut Ui, view: &mut View<'_>, ids: &[CueId], foot: Rect) {
    let at = |x: f32| Rect::from_min_size(pos2(x, foot.top()), vec2(FOOT, FOOT));
    // As the Mac's Network cue: the reset at the left, the zoom at the right.
    let further = at(foot.right() - FOOT);
    let out = at(further.left() - 4.0 - FOOT);
    let mut button = |rect, icon, name| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            glyph(ui, icon, name).clicked()
        })
        .inner
    };
    if button(out, Icon::Less, strings::PATH_ZOOM_OUT) {
        view.win.inspector.path.canvas.zoom_by(1.0 / ZOOM);
    }
    if button(further, Icon::More, strings::PATH_ZOOM_IN) {
        view.win.inspector.path.canvas.zoom_by(ZOOM);
    }
    if button(at(foot.left()), Icon::Reset, strings::PATH_RESET) {
        view.win.inspector.path.canvas.choose(Vec::new());
        edit(view, ids, None, |p| p.points.clear());
    }
}

fn glyph(ui: &mut Ui, icon: Icon, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(FOOT, FOOT), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
    let look = Look::from(ui);
    let colour = if response.is_pointer_button_down_on() {
        look.text
    } else {
        ctl::ink(&look, enabled).gamma_multiply(0.7)
    };
    icons::draw(ui.painter(), rect.shrink(1.25), icon, colour);
    response.on_hover_text(name)
}

fn settings_rows(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let network = matches!(chosen.first().kind, CueKind::Network { .. });
    let names = [
        strings::PATH_WIDTH,
        strings::PATH_HEIGHT,
        strings::PATH_MERGE,
    ];
    let names = || names.iter().take(if network { 2 } else { 3 });
    let wide = names()
        .map(|n| ctl::text_width(ui, n, Size::Small).ceil())
        .fold(0.0, f32::max);
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.spacing_mut().interact_size.y = FIELD_H;
    for &name in names() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            picture::row_label(ui, wide, name);
            let is_merge = name == strings::PATH_MERGE;
            let is_wide = name == strings::PATH_WIDTH;
            entry(
                ui,
                view,
                chosen,
                name,
                move |c| match rules::of(&c.kind) {
                    Some(p) if is_merge => merge_text(&p),
                    Some(p) => crate::geometry::number(if is_wide { p.width } else { p.height }),
                    None => String::new(),
                },
                move |_, cue, text| {
                    if is_merge {
                        merge_typed(cue, text)
                    } else {
                        size_typed(cue, text, is_wide)
                    }
                },
                Entry::new(if is_merge { 49.0 } else { 66.0 })
                    .small()
                    .right()
                    .high(FIELD_H),
            );
            if is_merge {
                ui.spacing_mut().item_spacing.x = 4.0;
                lead(ui, "%");
            }
        });
    }
    if !network {
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        ticks(ui, view, chosen);
    }
}

/// The canvas with its tools, the pop-up of where the axes cross and the chosen points' values.
/// All of it looks as on a dark window, in light too.
fn canvas(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, rect: Rect) {
    let (id, locked) = (chosen.first().id, view.doc.show_mode());
    let ids = ids(chosen);
    let ctx = ui.ctx().clone();
    let canvas_id = egui::Id::unique("fade path canvas");
    // Clicks only: a widget that also takes drags gets the press on a button drawn over it. The
    // canvas follows the pointer itself.
    let response = ui.interact(rect, canvas_id, Sense::click());
    if !locked {
        view.win.inspector.take_keys(canvas_id);
    }
    let pressed =
        response.is_pointer_button_down_on() || response.clicked() || response.middle_clicked();
    if pressed && ctx.input(|i| i.pointer.any_pressed()) {
        // What is typed of the points chosen before this press is theirs. A press in their own
        // fields, which lie over the canvas, is not the canvas's.
        end_typing(view);
    }
    let Some(stored) = view.doc.store.cue(id) else {
        return;
    };
    let cue = view.win.sent.cue(view.out, stored).into_owned();
    let Some(path) = rules::of(&cue.kind) else {
        return;
    };
    let made = {
        // Only a Fade has a target whose place to mark.
        let home = match cue.kind {
            CueKind::Fade { mode, .. } => super::fade_geometry::target(&view.doc.store, &cue)
                .and_then(|t| crate::geometry::geometry(&t.kind))
                .map(|from| rules::home(&path, mode, from)),
            _ => None,
        };
        let canvas = &mut view.win.inspector.path.canvas;
        canvas.show(ui, &response, &path, home, locked)
    };
    for one in made {
        match one {
            Made::Began => view.win.inspector.new_gesture(),
            Made::Points { points, drag } => {
                let join = drag.then(|| view.win.inspector.gesture_key()).flatten();
                edit(view, &ids, join, |p| p.points.clone_from(&points));
            }
            Made::Full => view.out.push(Do::Refuse(strings::PATH_TOO_MANY.to_owned())),
        }
    }
    let outer = std::mem::replace(&mut view.look, Look::of(true));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        *ui.visuals_mut() = ctx.style_of(egui::Theme::Dark).visuals.clone();
        origin(ui, view, &ids, id, rect, locked);
        point_fields(ui, view, chosen, rect, locked);
        tools(ui, view, &ids, id, rect, locked);
    });
    view.look = outer;
}

fn origin(ui: &mut Ui, view: &mut View<'_>, ids: &[CueId], id: CueId, rect: Rect, locked: bool) {
    let now = path_now(view, id).origin;
    let items = rules::ORIGINS.map(|o| (o, strings::path_origin(o).to_owned()));
    let width = ctl::popup_width(ui, &items.each_ref().map(|i| i.1.as_str()), Size::Mini);
    let at = rect.right_top() + vec2(-8.0 - width, 4.0);
    let room = Rect::from_min_size(at, vec2(width, Size::Mini.height()));
    let builder = egui::UiBuilder::new().max_rect(room);
    let picked = ui.scope_builder(builder, |ui| {
        let name = strings::PATH_ORIGIN;
        ui.add_enabled_ui(!locked, |ui| {
            pick_sized(ui, name, width, Size::Mini, Some(&now), &items)
        })
        .inner
    });
    if let Some(to) = picked.inner {
        edit(view, ids, None, |p| p.origin = to);
    }
}

/// The path as the edits sent leave it.
fn path_now(view: &View<'_>, id: CueId) -> FadePath {
    let stored = view.doc.store.cue(id);
    stored
        .and_then(|cue| {
            rules::of(&view.win.sent.cue(view.out, cue).kind).map(std::borrow::Cow::into_owned)
        })
        .unwrap_or_default()
}

/// The chosen points' values, at the canvas's foot: typing sets them all.
fn point_fields(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, rect: Rect, locked: bool) {
    const WIDE: f32 = 64.0;
    let cues = shown(view, &ids(chosen));
    let cues: Vec<&Cue> = cues.iter().collect();
    let Some(chosen) = Chosen::new(&cues) else {
        return;
    };
    let count = rules::of(&chosen.first().kind).map_or(0, |p| p.points.len());
    let points = view.win.inspector.path.canvas.chosen(count);
    if points.is_empty() {
        return;
    }
    let size = vec2(2.0 * WIDE + 8.0, FIELD_H);
    let room = Rect::from_min_size(rect.right_bottom() - vec2(8.0, 8.0) - size, size);
    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
        ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (is_x, name) in [
                    (true, strings::PATH_POINT_X),
                    (false, strings::PATH_POINT_Y),
                ] {
                    let (shown, set) = (points.clone(), points.clone());
                    entry(
                        ui,
                        view,
                        chosen,
                        name,
                        move |c| point_text(c, &shown, is_x),
                        move |_, cue, text| point_typed(cue, &set, text, is_x),
                        Entry::new(WIDE).small().right().high(FIELD_H),
                    );
                }
            });
        });
    });
}

fn coordinate(p: &Pair, is_x: bool) -> f64 {
    if is_x { p.x } else { p.y }
}

fn point_text(cue: &Cue, chosen: &[usize], is_x: bool) -> String {
    let path = rules::of(&cue.kind);
    let points = path.as_deref().map_or(&[][..], |p| &p.points);
    let mut values = chosen
        .iter()
        .filter_map(|i| points.get(*i))
        .map(|p| coordinate(p, is_x));
    match values.next() {
        Some(first) if values.all(|v| v == first) => rules::decimal(first),
        Some(_) => strings::PATH_MIXED.to_owned(),
        None => String::new(),
    }
}

fn point_typed(cue: &Cue, chosen: &[usize], text: &str, is_x: bool) -> Typed {
    if matches!(text.trim(), "" | strings::PATH_MIXED) {
        return Ok(None);
    }
    let value = number(text).filter(|v| v.abs() <= MAX_PATH_VALUE);
    let value = rules::tidy(value.ok_or(strings::PATH_BAD_POINT)?);
    Ok(part(cue, |path| {
        for i in chosen {
            if let Some(p) = path.points.get_mut(*i) {
                *(if is_x { &mut p.x } else { &mut p.y }) = value;
            }
        }
    }))
}

/// The tools down the canvas's left, and the help button at its foot. They scroll in a short tab.
fn tools(ui: &mut Ui, view: &mut View<'_>, ids: &[CueId], id: CueId, rect: Rect, locked: bool) {
    let picks = [
        (Tool::Select, Icon::SelectBox, strings::PATH_SELECT),
        (Tool::Draw, Icon::Pencil, strings::PATH_DRAW),
        (Tool::Circle, Icon::Ring, strings::PATH_CIRCLE),
    ];
    let clockwise = !ui.input(|i| i.modifiers.alt);
    let changes = [
        (
            Change::FlipVertical,
            Icon::FlipVertical,
            strings::PATH_FLIP_VERTICAL,
        ),
        (
            Change::FlipHorizontal,
            Icon::FlipHorizontal,
            strings::PATH_FLIP_HORIZONTAL,
        ),
        (Change::Turn { clockwise }, Icon::Turn, strings::PATH_TURN),
        (Change::Reverse, Icon::Reverse, strings::PATH_REVERSE),
    ];
    let empty = path_now(view, id).points.is_empty();
    let count = (picks.len() + changes.len()) as f32;
    // The strip gives way to the help button before the column scrolls.
    let gaps = TOOL_GAP * count;
    let under = 4.0 + HELP + 8.0;
    let high = ((rect.height() - under - gaps) / count).clamp(LEAST_TOOL, TOOL.y);
    let least = gaps + count * high + under;
    let column = rect.with_max_x(rect.left() + TOOLS_W);
    ui.scope_builder(egui::UiBuilder::new().max_rect(column), |ui| {
        ui.set_clip_rect(column.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .id_salt("fade path tools")
            .auto_shrink(false)
            .show(ui, |ui| {
                let size = vec2(TOOLS_W, rect.height().max(least));
                let (board, _) = ui.allocate_exact_size(size, Sense::hover());
                let left = board.left() + (TOOLS_W - TOOL.x) / 2.0;
                let mut top = board.top() + TOOL_GAP;
                let mut next = || {
                    let rect = Rect::from_min_size(pos2(left, top), vec2(TOOL.x, high));
                    top += high + TOOL_GAP;
                    rect
                };
                for (tool, icon, name) in picks {
                    let lit = view.win.inspector.path.canvas.tool == tool;
                    if tool_button(ui, next(), icon, name, Some(lit), !locked) {
                        view.win.inspector.path.canvas.use_tool(tool);
                    }
                }
                for (change, icon, name) in changes {
                    if tool_button(ui, next(), icon, name, None, !locked && !empty) {
                        end_typing(view);
                        let points = path_now(view, id).points;
                        let points = view.win.inspector.path.canvas.changed(change, &points);
                        edit(view, ids, None, |p| p.points.clone_from(&points));
                    }
                }
                let at = pos2(board.center().x - HELP / 2.0, board.bottom() - 8.0 - HELP);
                help(ui, Rect::from_min_size(at, vec2(HELP, HELP)));
            });
    });
}

/// A tool: its picture in white on a dark face, or a blue one while it is the one in hand.
fn tool_button(
    ui: &mut Ui,
    rect: Rect,
    icon: Icon,
    name: &str,
    lit: Option<bool>,
    free: bool,
) -> bool {
    let sense = if free { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, ui.scope_id().with(name), sense);
    response.widget_info(|| match lit {
        Some(lit) => WidgetInfo::selected(Role::Button, free, lit, name),
        None => WidgetInfo::labeled(Role::Button, free, name),
    });
    let face = if lit == Some(true) { TOOL_ON } else { TOOL_OFF };
    ui.painter().rect_filled(rect, 4, face);
    // One solid grey while it is off: its lines cross, and would show where they do.
    let ink = egui::Color32::from_gray(if free { 255 } else { 75 });
    let glyph = Rect::from_center_size(rect.center(), vec2(15.0, 15.0));
    icons::draw(ui.painter(), glyph, icon, ink);
    response.on_hover_text(name).clicked()
}

/// The help button, whose keys and tools are told in a pop-over until a click elsewhere.
fn help(ui: &mut Ui, rect: Rect) {
    let button = ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ctl::Button::new(strings::PATH_HELP)
            .bezel(ctl::Bezel::Help)
            .show(ui)
    });
    egui::Popup::from_toggle_button_response(&button.inner)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(300.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let look = Look::from(ui);
            let line = |ui: &mut Ui, text: &str, font: egui::FontId| {
                ui.label(egui::RichText::new(text).font(font).color(look.label))
            };
            line(ui, strings::PATH_HELP_TITLE, theme::bold(11.0));
            line(ui, strings::PATH_HELP_TEXT, ctl::font(Size::Small));
        });
}
