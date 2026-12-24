// SPDX-License-Identifier: GPL-3.0-or-later

//! The status window's Logs page, as the macOS app's: ticks for what is listed and recorded and
//! a search field over a table of the engine's records (time, level, kind, message), newest at
//! the bottom, then Empty Log, the least level shown, and Refresh. Only the rows in view are
//! drawn.

use eframe::egui::{self, Rect, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use openlab_core::protocol::{LogEntry, LogKind, LogLevel, Request, ResultData, WireWarning};
use openlab_core::{Command, WorkspaceSetting};

use super::controls::{self, Button, Size, Tick};
use super::status::{self, GAP, PAGE_MARGIN};
use super::window::{Do, View};
use crate::strings;

/// How many records the page reads from the engine.
const TAIL: u32 = 1_000;

/// Reads the engine's newest records when the page is first shown in an opened window, as the
/// Mac's does, and when some went missing since.
pub fn read_tail(view: &mut View<'_>) {
    let run = view.doc.store.log_run;
    let state = &mut view.win.status;
    if state.log_run != run {
        state.log_run = run;
        state.cleared_up_to = 0;
        state.tail_failed = false;
    }
    if view.doc.store.log_gap || !view.win.status.tail_read {
        ask_tail(view);
    }
}

fn ask_tail(view: &mut View<'_>) {
    // Another computer keeps its show log to itself.
    if view.win.status.log_asked || !view.bound || view.doc.is_remote() {
        return;
    }
    view.win.status.log_asked = true;
    view.win.status.tail_read = true;
    view.out.push(Do::Ask(
        Request::LogTail { max: Some(TAIL) },
        Box::new(|app, key, answer| {
            let read = match answer.map(|body| body.data) {
                Ok(Some(ResultData::LogTail {
                    entries,
                    seq,
                    dropped,
                })) => Some((entries, seq, dropped)),
                _ => None,
            };
            if let Some(window) = app.window_mut(key) {
                window.status.log_asked = false;
                window.status.tail_failed = read.is_none();
                if let Some((_, _, dropped)) = &read {
                    window.status.log_dropped = *dropped;
                }
            }
            if let Some(doc) = app.client.doc_mut(key) {
                match read {
                    Some((entries, seq, _)) => doc.store.set_log(entries, seq),
                    // What is listed stays, and the foot says so: not asked for again until
                    // more is missed.
                    None => doc.store.log_gap = false,
                }
            }
        }),
    ));
}

/// How severe a level is: the Show pop-up lists a level and every worse one.
fn severity(level: LogLevel) -> usize {
    match level {
        LogLevel::Debug => 0,
        LogLevel::Info => 1,
        LogLevel::Warn => 2,
        LogLevel::Error => 3,
    }
}

/// A record's kind, as the engine names it.
pub fn kind(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Go => "go",
        LogKind::Transport => "transport",
        LogKind::Trigger => "trigger",
        LogKind::CueStart => "cue_start",
        LogKind::CueStop => "cue_stop",
        LogKind::CueFail => "cue_fail",
        LogKind::OscIn => "osc_in",
        LogKind::OscOut => "osc_out",
        LogKind::MidiIn => "midi_in",
        LogKind::MidiOut => "midi_out",
        LogKind::Device => "device",
        LogKind::Document => "document",
        LogKind::Engine => "engine",
    }
}

/// The inputs that start or stop cues: listed only while Cue starts is ticked.
fn is_cue_record(kind: LogKind) -> bool {
    matches!(
        kind,
        LogKind::Go | LogKind::Transport | LogKind::Trigger | LogKind::CueStart | LogKind::CueStop
    )
}

/// A record's message. The engine records a warning as `warning` and its wire form: the page
/// says it in the Warnings page's words, never as the wire's text with ids.
pub fn message(entry: &LogEntry, label: strings::Label) -> String {
    entry
        .message
        .strip_prefix("warning ")
        .and_then(|json| serde_json::from_str::<WireWarning>(json).ok())
        .map_or_else(|| entry.message.clone(), |w| strings::warning(&w, label))
}

/// A record as the table shows it.
struct Line {
    time: String,
    level: LogLevel,
    kind: &'static str,
    message: String,
}

/// Whether the page lists a record: its level, the Cue starts tick and the search.
fn listed(
    line: &Line,
    source: Option<&str>,
    least: usize,
    cue_starts: bool,
    cue_record: bool,
    search: &str,
) -> bool {
    if severity(line.level) < least {
        return false;
    }
    // Warnings and errors are always listed, whatever the tick says.
    if !cue_starts && cue_record && severity(line.level) < severity(LogLevel::Warn) {
        return false;
    }
    let words = search.trim().to_lowercase();
    if words.is_empty() {
        return true;
    }
    [
        line.time.as_str(),
        strings::log_level(line.level),
        line.kind,
        line.message.as_str(),
        source.unwrap_or(""),
    ]
    .iter()
    .any(|t| t.to_lowercase().contains(&words))
}

/// The columns' widths: Time, Level and Kind as the Mac's, Message the rest.
const WIDTHS: [f32; 3] = [100.0, 64.0, 80.0];
const ROW: f32 = 24.0;
const SEARCH_WIDTH: f32 = 180.0;
const TICK_GAP: f32 = 12.0;
/// The least room between the last tick and the search field.
const SEARCH_GAP: f32 = 16.0;

pub fn page(ui: &mut Ui, view: &mut View<'_>, page: Rect) {
    let look = view.look;
    let left = page.left() + PAGE_MARGIN;
    let right = page.right() - PAGE_MARGIN;
    let top = page.top() + PAGE_MARGIN;

    // The ticks and the search field.
    let bar_h = Size::Regular.field_height() + 1.0;
    let bar = Rect::from_min_max(pos2(left, top), pos2(right, top + bar_h));
    let settings = &view.doc.store.workspace().settings;
    let mut cue_starts = view.win.status.cue_starts;
    let recorded = [
        (
            settings.log_osc_in,
            strings::LOG_OSC_IN,
            strings::LOG_OSC_IN_TIP,
        ),
        (
            settings.log_osc_out,
            strings::LOG_OSC_OUT,
            strings::LOG_OSC_OUT_TIP,
        ),
        (
            settings.log_midi_in,
            strings::LOG_MIDI_IN,
            strings::LOG_MIDI_IN_TIP,
        ),
        (
            settings.log_midi_out,
            strings::LOG_MIDI_OUT,
            strings::LOG_MIDI_OUT_TIP,
        ),
    ];
    let mut set = None;
    let mut search = std::mem::take(&mut view.win.status.search);
    let ticks_end = ui.scope_builder(UiBuilder::new().max_rect(bar), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = TICK_GAP;
            let tick = |on: bool| if on { Tick::On } else { Tick::Off };
            if controls::check(ui, tick(cue_starts), strings::LOG_CUE_STARTS, Size::Regular)
                .on_hover_text(strings::LOG_CUE_STARTS_TIP)
                .clicked()
            {
                cue_starts = !cue_starts;
            }
            for (i, (on, name, tip)) in recorded.iter().enumerate() {
                if controls::check(ui, tick(*on), name, Size::Regular)
                    .on_hover_text(*tip)
                    .clicked()
                {
                    let value = !on;
                    set = Some(match i {
                        0 => WorkspaceSetting::LogOscIn { value },
                        1 => WorkspaceSetting::LogOscOut { value },
                        2 => WorkspaceSetting::LogMidiIn { value },
                        _ => WorkspaceSetting::LogMidiOut { value },
                    });
                }
            }
        });
        ui.min_rect().right()
    });
    // The search field keeps to the right, but never over the ticks: a window too narrow for
    // both is made wider, as the Mac's is.
    let search_rect = Rect::from_min_size(
        pos2(
            (right - SEARCH_WIDTH).max(ticks_end.inner + SEARCH_GAP),
            top,
        ),
        vec2(SEARCH_WIDTH, bar_h),
    );
    ui.scope_builder(UiBuilder::new().max_rect(search_rect), |ui| {
        controls::search(
            ui,
            &mut search,
            SEARCH_WIDTH,
            Size::Regular,
            strings::LOG_SEARCH,
            strings::LOG_SEARCH,
        );
    });
    view.win.status.search = search;
    view.win.status.cue_starts = cue_starts;
    if let Some(setting) = set {
        view.out
            .push(Do::Settings(Command::SetWorkspaceSetting { setting }));
    }

    // The table.
    let foot_top = page.bottom() - PAGE_MARGIN - Size::Regular.height();
    let table = Rect::from_min_max(pos2(left, bar.bottom() + GAP), pos2(right, foot_top - GAP));
    let painter = ui.painter().clone();
    status::bezel(&painter, table, &look);
    let inner = table.shrink(1.0);
    let store = &view.doc.store;
    let name = super::warnings::labeler(store);
    let state = &view.win.status;
    let mut zone = Zone::default();
    let lines: Vec<Line> = store
        .log
        .iter()
        .filter(|(seq, _)| *seq > state.cleared_up_to)
        .filter_map(|(_, e)| {
            let line = Line {
                time: clock(e.time_ms, zone.offset(e.time_ms.div_euclid(1_000))),
                level: e.level,
                kind: kind(e.kind),
                message: message(e, &name),
            };
            listed(
                &line,
                e.source.as_deref(),
                state.least_level,
                state.cue_starts,
                is_cue_record(e.kind),
                &state.search,
            )
            .then_some(line)
        })
        .collect();
    let any_record = store.log.iter().any(|(seq, _)| *seq > state.cleared_up_to);
    let message_width = (inner.width()
        - controls::TABLE_LEAD
        - WIDTHS.iter().sum::<f32>()
        - 3.0 * controls::CELL_SPACING
        - 4.0)
        .max(40.0);
    let widths = [WIDTHS[0], WIDTHS[1], WIDTHS[2], message_width];
    let columns = controls::table_columns(inner.left(), &widths);
    // The header.
    let header = Rect::from_min_size(inner.min, vec2(inner.width(), controls::HEADER_HEIGHT));
    painter.rect_filled(header, 0, look.bar);
    for (i, (column, title)) in columns.iter().zip(strings::LOG_COLUMNS).enumerate() {
        controls::header_cell(&painter, header.top(), *column, title, &look, i == 3);
    }
    painter.line_segment(
        [
            pos2(header.left(), header.bottom() - 0.5),
            pos2(header.right(), header.bottom() - 0.5),
        ],
        egui::Stroke::new(1.0, look.line),
    );
    let mut at_end = state.log_at_end;
    let mut notes = Vec::new();
    if state.tail_failed {
        notes.push(strings::LOG_TAIL_FAILED.to_owned());
    }
    if state.log_dropped > 0 {
        notes.push(strings::log_dropped(state.log_dropped));
    }
    let body = Rect::from_min_max(pos2(inner.left(), header.bottom()), inner.max);
    if lines.is_empty() {
        let said = if any_record {
            strings::LOG_EMPTY_FILTERED
        } else {
            strings::LOG_EMPTY
        };
        let wrap = (body.width() - 48.0).max(0.0);
        let galley = painter.layout(
            said.to_owned(),
            controls::font(Size::Regular),
            look.label_dim,
            wrap,
        );
        let at = pos2(body.center().x - galley.size().x / 2.0, body.top() + 48.0);
        let rect = Rect::from_min_size(at, galley.size());
        painter.galley(at, galley, look.label_dim);
        ui.interact(rect, ui.scope_id().with("log empty"), Sense::hover())
            .widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, said));
    }
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ui.set_clip_rect(body.intersect(ui.clip_rect()));
        // Before the rows are counted: a gap they are drawn without would put the newest ones
        // further out of view with each record.
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        // New records are followed while the list is at its end, as the Mac's: put there before
        // the rows are drawn, for egui's own `stick_to_bottom` is a frame behind, and asks for
        // no other.
        let end = (lines.len() as f32 * ROW - body.height()).max(0.0);
        let mut area = ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("log rows");
        if at_end {
            // Past the end of the last frame's rows is no pull past the end, to spring back.
            ui.spacing_mut().scroll.kinetic.rubber_band = false;
            area = area.vertical_scroll_offset(end);
        }
        let shown = area.show_rows(ui, ROW, lines.len(), |ui, range| {
            for line in lines.get(range).unwrap_or_default() {
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                response.widget_info(|| WidgetInfo::labeled(egui::Role::Row, true, &line.message));
                let message = columns.last().map_or(rect.left(), |(l, _)| *l);
                if ui.ctx().pointer_hover_pos().is_some_and(|p| p.x >= message) {
                    response.on_hover_text(&line.message);
                }
                let p = ui.painter();
                let colour = |time: bool| {
                    if line.level == LogLevel::Error && !time {
                        look.red
                    } else {
                        look.label
                    }
                };
                // AppKit sets a row's text high in its row, not centred.
                let baseline = rect.top() + 10.5;
                let cells = [
                    (line.time.as_str(), false, true),
                    (strings::log_level(line.level), true, false),
                    (line.kind, false, false),
                    (line.message.as_str(), false, false),
                ];
                for ((text, strong, time), (l, r)) in cells.iter().zip(&columns) {
                    let font = if *strong {
                        super::theme::semibold(11.0)
                    } else {
                        egui::FontId::proportional(11.0)
                    };
                    let room = (r - l).max(0.0);
                    let mut job = egui::text::LayoutJob::simple_singleline(
                        (*text).to_owned(),
                        font.clone(),
                        colour(*time),
                    );
                    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
                    let galley = p.layout_job(job);
                    let at = pos2(*l, baseline);
                    let first = galley
                        .rows
                        .first()
                        .and_then(|r| r.row.glyphs.first())
                        .map_or(galley.size().y * 0.8, |g| g.pos.y);
                    p.galley(pos2(at.x, at.y - first), galley, colour(*time));
                }
            }
        });
        at_end = shown.state.clamped_offset().y >= end - 0.5;
    });
    view.win.status.log_at_end = at_end;

    // Empty Log, the least level shown, Refresh.
    let foot = Rect::from_min_size(
        pos2(left, foot_top),
        vec2(right - left, Size::Regular.height()),
    );
    let mut clear = false;
    let mut refresh = false;
    let mut least = view.win.status.least_level;
    ui.scope_builder(UiBuilder::new().max_rect(foot), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            clear = Button::new(strings::LOG_CLEAR).show(ui).clicked();
            controls::label(
                ui,
                strings::LOG_SHOW,
                controls::font(Size::Regular),
                look.label,
                None,
            );
            let (insets_l, insets_r) = (12.0, 36.0);
            let widest = strings::LOG_LEVELS
                .iter()
                .map(|t| controls::text_width(ui, t, Size::Regular))
                .fold(0.0, f32::max)
                .ceil();
            let chosen = strings::LOG_LEVELS.get(least).copied().unwrap_or_default();
            controls::popup(
                ui,
                chosen,
                Some(widest + insets_l + insets_r),
                Size::Regular,
                false,
                |ui| {
                    for (i, name) in strings::LOG_LEVELS.iter().enumerate() {
                        if controls::menu_choice(ui, i == least, *name).clicked() {
                            least = i;
                        }
                    }
                },
            );
            refresh = Button::new(strings::LOG_REFRESH).show(ui).clicked();
            if !notes.is_empty() {
                let room = ui.available_width();
                controls::label(
                    ui,
                    &notes.join("  "),
                    controls::font(Size::Regular),
                    look.label_dim,
                    Some(room),
                );
            }
        });
    });
    view.win.status.least_level = least;
    if clear {
        let store = &view.doc.store;
        let newest = store.log.back().map_or(0, |(seq, _)| *seq);
        let state = &mut view.win.status;
        state.cleared_up_to = state.cleared_up_to.max(newest);
        state.log_dropped = 0;
        state.tail_failed = false;
    }
    if refresh {
        ask_tail(view);
    }
}

/// The offset from UTC at each record's time: asked for once a quarter of an hour of records, as
/// no zone changes within one.
#[derive(Default)]
struct Zone {
    known: Option<(i64, i64)>,
}

impl Zone {
    fn offset(&mut self, utc: i64) -> i64 {
        let quarter = utc.div_euclid(900);
        match self.known {
            Some((of, offset)) if of == quarter => offset,
            _ => {
                let offset = crate::local_time::utc_offset_at(utc).unwrap_or_default();
                self.known = Some((quarter, offset));
                offset
            }
        }
    }
}

/// The time of day where the computer is, `offset` seconds from UTC.
fn clock(time_ms: i64, offset: i64) -> String {
    let seconds = time_ms
        .div_euclid(1_000)
        .saturating_add(offset)
        .rem_euclid(86_400);
    let (h, m, s) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    format!("{h:02}:{m:02}:{s:02}.{:03}", time_ms.rem_euclid(1_000))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: LogLevel, message: &str) -> Line {
        Line {
            time: "11:00:00.000".to_owned(),
            level,
            kind: "cue_start",
            message: message.to_owned(),
        }
    }

    /// The Show pop-up lists a level and every worse one; Cue starts off hides cue records but
    /// never a warning; the search looks in every column and the record's source.
    #[test]
    fn a_record_is_listed_by_its_level_the_tick_and_the_search() {
        let info = line(LogLevel::Info, "cue 1 started");
        let warn = line(LogLevel::Warn, "cue 1 broke");
        assert!(listed(&info, None, 0, true, true, ""));
        assert!(!listed(&info, None, 2, true, true, ""));
        assert!(listed(&warn, None, 2, true, true, ""));
        assert!(!listed(&info, None, 0, false, true, ""));
        assert!(listed(&warn, None, 0, false, true, ""));
        assert!(listed(&info, None, 0, false, false, ""));
        assert!(listed(&info, None, 0, true, true, "STARTED"));
        assert!(listed(&info, None, 0, true, true, "info"));
        assert!(listed(
            &info,
            Some("osc 192.0.2.7"),
            0,
            true,
            true,
            "192.0.2"
        ));
        assert!(!listed(&info, None, 0, true, true, "zzzz"));
    }
}
