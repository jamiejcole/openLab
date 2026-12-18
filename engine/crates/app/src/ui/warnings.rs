// SPDX-License-Identifier: GPL-3.0-or-later

//! The status window's Warnings page, as the macOS app's: a summary over one list of what is
//! wrong now (each cue with a problem, what is wrong with the workspace or the computer, what went
//! wrong while running), each row a marker, a title and the reasons under it, with a button to
//! find missing files where that is what is wrong. Choosing a row shows its cue. A row can be
//! hidden for as long as the window is open, and the hidden rows shown again.

use eframe::egui::{
    self, Color32, Galley, Rect, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use openlab_core::CueId;
use openlab_core::protocol::WireProblem;
use std::sync::Arc;

use super::actions::Action;
use super::controls::{self, Button, Size, Tick};
use super::icons::{self, Icon};
use super::status::{self, GAP, PAGE_MARGIN};
use super::window::{Do, View};
use crate::store::Store;
use crate::{cues, strings};

/// What the footer counts: things that are wrong now.
pub fn count(store: &Store) -> usize {
    store.broken().count() + store.warnings.len()
}

/// One row of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Which row it is: the same thing wrong keeps it while its words change.
    pub key: String,
    pub cue: Option<CueId>,
    /// A cue that cannot play (the red cross), not a notice (the caution mark).
    pub broken: bool,
    pub title: String,
    pub detail: String,
    /// What is wrong is a missing file, so the row offers Find Missing Files.
    pub relink: bool,
}

impl Row {
    /// What hiding the row remembers: its words too, so a changed problem shows again.
    pub fn hide_key(&self) -> String {
        format!("{}|{}", self.key, self.detail)
    }
}

/// Every row there is, hidden ones included: the cues with a problem in the order of the lists,
/// then the workspace's warnings, then those that came while running, newest first, each said
/// once.
pub fn rows(store: &Store) -> Vec<Row> {
    let name = |id: CueId| {
        store
            .cue(id)
            .map_or_else(|| strings::CUE_GONE.to_owned(), |c| cues::title(store, c))
    };
    // A row's title is the cue's number and name two spaces apart, as the Mac's list of them.
    let title = |id: CueId| {
        store.cue(id).map_or_else(
            || strings::CUE_GONE.to_owned(),
            |c| {
                let label = cues::label(store, c);
                match c.number.as_deref().filter(|n| !n.is_empty()) {
                    Some(number) => format!("{number}  {label}"),
                    None => label.into_owned(),
                }
            },
        )
    };
    let mut broken: Vec<CueId> = store.broken().map(|(id, _)| id).collect();
    broken.sort_by_key(|id| store.index().path(*id));
    let mut rows: Vec<Row> = broken
        .iter()
        .map(|id| {
            let problems = store.problems(*id);
            Row {
                key: format!("cue {id:?}"),
                cue: Some(*id),
                broken: true,
                title: title(*id),
                detail: problems
                    .iter()
                    .map(|p| strings::problem(p, &name))
                    .collect::<Vec<_>>()
                    .join("\n"),
                relink: problems
                    .iter()
                    .any(|p| matches!(p, WireProblem::MediaMissing { .. })),
            }
        })
        .collect();
    let notices = store
        .warnings
        .iter()
        .map(|w| ("warning", w))
        .chain(store.runtime_warnings.iter().rev().map(|w| ("running", w)));
    for (from, warning) in notices {
        let (text, cue) = strings::warning(warning, &name);
        let (title, detail) = match cue {
            Some(cue) => (title(cue), text),
            None => (text, String::new()),
        };
        let key = format!("{from} {cue:?} {title} {detail}");
        if rows.iter().any(|r| r.key == key) {
            continue;
        }
        rows.push(Row {
            key,
            cue,
            broken: false,
            title,
            detail,
            relink: false,
        });
    }
    rows
}

/// The rows listed: all of them less the hidden ones, unless those are shown.
pub fn listed(view: &View<'_>) -> Vec<Row> {
    let state = &view.win.status;
    rows(&view.doc.store)
        .into_iter()
        .filter(|r| state.show_hidden || !state.hidden.contains(&r.hide_key()))
        .collect()
}

/// The summary over the list.
pub fn summary(all: usize, hidden: usize) -> String {
    let said = match all {
        0 => strings::WARNINGS_NONE.to_owned(),
        1 => strings::WARNINGS_ONE.to_owned(),
        n => format!("{n} warnings"),
    };
    if hidden == 0 {
        said
    } else {
        format!("{said} ({hidden} hidden)")
    }
}

/// How far in from the cell's left the marker is, the marker's side, and the room above and
/// below a row's words and between them.
const INSET: f32 = 6.0;
const MARKER: f32 = 16.0;
const TOP: f32 = 4.0;
const SPACING: f32 = 2.0;
/// AppKit's line for a 12-point title is a point taller than egui's.
const NUDGE: f32 = 1.0;
/// Where a row's cell starts inside the list's edge.
const CELL_LEAD: f32 = 7.0;

/// A row laid out at a width: its words wrapped, and how tall it is.
struct Laid {
    title: Arc<Galley>,
    detail: Option<Arc<Galley>>,
    height: f32,
}

fn lay_out(ui: &Ui, row: &Row, width: f32, colours: (Color32, Color32)) -> Laid {
    let column = (width - INSET - MARKER - INSET - INSET).max(40.0);
    let painter = ui.painter();
    let title_text = if row.title.is_empty() {
        " ".to_owned()
    } else {
        row.title.clone()
    };
    let title = painter.layout(title_text, super::theme::semibold(12.0), colours.0, column);
    let detail = (!row.detail.is_empty()).then(|| {
        painter.layout(
            row.detail.clone(),
            egui::FontId::proportional(11.0),
            colours.1,
            column,
        )
    });
    let mut h = TOP + title.size().y + NUDGE;
    if let Some(detail) = &detail {
        h += SPACING + detail.size().y;
    }
    if row.relink {
        h += SPACING + Size::Small.height();
    }
    let height = (h.max(TOP + MARKER) + TOP).ceil();
    Laid {
        title,
        detail,
        height,
    }
}

pub fn page(ui: &mut Ui, view: &mut View<'_>, page: Rect) {
    let look = view.look;
    let all = rows(&view.doc.store);
    let hidden = all
        .iter()
        .filter(|r| view.win.status.hidden.contains(&r.hide_key()))
        .count();
    let rows = listed(view);
    let painter = ui.painter().clone();
    let left = page.left() + PAGE_MARGIN;
    let right = page.right() - PAGE_MARGIN;

    // The summary.
    let summary = summary(all.len(), hidden);
    let mut job = egui::text::LayoutJob::simple_singleline(
        summary.clone(),
        super::theme::semibold(13.0),
        look.label,
    );
    job.wrap =
        egui::text::TextWrapping::truncate_at_width(right - left - 2.0 * controls::LABEL_INSET);
    let galley = painter.layout_job(job);
    let summary_rect = Rect::from_min_size(
        pos2(left, page.top() + PAGE_MARGIN),
        // AppKit's line for 13-point text is a point taller than egui's.
        vec2(right - left, Size::Regular.line() + 1.0),
    );
    painter.galley(
        pos2(
            summary_rect.left() + controls::LABEL_INSET,
            summary_rect.top(),
        ),
        galley,
        look.label,
    );
    ui.interact(
        summary_rect,
        ui.scope_id().with("warnings summary"),
        Sense::hover(),
    )
    .widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &summary));

    // The list.
    let buttons_top = page.bottom() - PAGE_MARGIN - Size::Regular.height();
    let list = Rect::from_min_max(
        pos2(left, summary_rect.bottom() + GAP),
        pos2(right, buttons_top - GAP),
    );
    status::bezel(&painter, list, &look);
    let inner = list.shrink(1.0);
    let chosen = view.win.status.chosen.clone();
    let locked = view.doc.show_mode();
    let mut picked: Option<usize> = None;
    let mut relink = false;
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.set_clip_rect(inner.intersect(ui.clip_rect()));
        ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("warnings list")
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                let width = ui.available_width();
                for (i, row) in rows.iter().enumerate() {
                    let selected = chosen.as_deref() == Some(row.key.as_str());
                    let dimmed = view.win.status.hidden.contains(&row.hide_key());
                    let colours = if selected {
                        (look.on_selection, look.on_selection)
                    } else if dimmed {
                        (look.faint, look.faint)
                    } else {
                        (look.label, look.label_dim)
                    };
                    let laid = lay_out(ui, row, width - CELL_LEAD, colours);
                    let (rect, response) =
                        ui.allocate_exact_size(vec2(width, laid.height), Sense::click());
                    let said = if row.detail.is_empty() {
                        row.title.clone()
                    } else {
                        format!("{}. {}", row.title, row.detail)
                    };
                    response.widget_info(|| {
                        WidgetInfo::selected(egui::Role::Row, true, selected, &said)
                    });
                    if response.clicked() {
                        picked = Some(i);
                    }
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let p = ui.painter();
                    p.rect_filled(rect, 0, controls::row_fill(&look, 0, selected, true));
                    let cell = rect.left() + CELL_LEAD;
                    let marker = Rect::from_min_size(
                        pos2(cell + INSET, rect.top() + TOP),
                        vec2(MARKER, MARKER),
                    );
                    let (icon, tint) = if row.broken {
                        (Icon::Broken, look.red)
                    } else {
                        (Icon::Warning, look.caution)
                    };
                    icons::draw(
                        p,
                        marker,
                        icon,
                        if selected { look.on_selection } else { tint },
                    );
                    let text_x = cell + INSET + MARKER + INSET + controls::LABEL_INSET;
                    let mut y = rect.top() + TOP;
                    let title_h = laid.title.size().y;
                    p.galley(pos2(text_x, y), laid.title, colours.0);
                    y += title_h + NUDGE;
                    if let Some(detail) = laid.detail {
                        y += SPACING;
                        let h = detail.size().y;
                        p.galley(pos2(text_x, y), detail, colours.1);
                        y += h;
                    }
                    if row.relink {
                        let button = Button::new(strings::WARNINGS_RELINK).size(Size::Small);
                        let size = button.fitting(ui);
                        let at = Rect::from_min_size(
                            pos2(text_x - controls::LABEL_INSET, y + SPACING),
                            size,
                        );
                        let pressed = ui
                            .scope_builder(UiBuilder::new().max_rect(at), |ui| {
                                ui.add_enabled_ui(!locked, |ui| button.show(ui)).inner
                            })
                            .inner
                            .clicked();
                        relink |= pressed;
                    }
                }
            });
    });

    // The buttons under it.
    let selected_row = chosen
        .as_deref()
        .and_then(|key| rows.iter().find(|r| r.key == key));
    let bar = Rect::from_min_size(
        pos2(left, buttons_top),
        vec2(right - left, Size::Regular.height()),
    );
    let mut inspect = false;
    let mut hide = false;
    let mut show_hidden = view.win.status.show_hidden;
    ui.scope_builder(UiBuilder::new().max_rect(bar), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            inspect = ui
                .add_enabled_ui(selected_row.is_some_and(|r| r.cue.is_some()), |ui| {
                    Button::new(strings::WARNINGS_INSPECT).show(ui)
                })
                .inner
                .clicked();
            let unhide =
                selected_row.is_some_and(|r| view.win.status.hidden.contains(&r.hide_key()));
            let name = if unhide {
                strings::WARNINGS_UNHIDE
            } else {
                strings::WARNINGS_HIDE
            };
            hide = ui
                .add_enabled_ui(selected_row.is_some(), |ui| Button::new(name).show(ui))
                .inner
                .clicked();
            let tick = if show_hidden { Tick::On } else { Tick::Off };
            if controls::check(ui, tick, strings::WARNINGS_SHOW_HIDDEN, Size::Regular).clicked() {
                show_hidden = !show_hidden;
            }
        });
    });

    if let Some(row) = picked.and_then(|i| rows.get(i)) {
        view.win.status.chosen = Some(row.key.clone());
        if let Some(cue) = row.cue {
            view.out.push(Do::Reveal(cue));
        }
    }
    if inspect && let Some(cue) = selected_row.and_then(|r| r.cue) {
        view.out.push(Do::Reveal(cue));
    }
    if hide && let Some(row) = selected_row {
        let key = row.hide_key();
        if !view.win.status.hidden.remove(&key) {
            view.win.status.hidden.insert(key);
        }
    }
    view.win.status.show_hidden = show_hidden;
    // A chosen row that is no longer listed is chosen no more.
    let still = view
        .win
        .status
        .chosen
        .as_deref()
        .is_some_and(|key| listed(view).iter().any(|r| r.key == key));
    if !still {
        view.win.status.chosen = None;
    }
    if relink {
        view.act(Action::FindMissing);
    }
}
