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
use openlab_core::protocol::{WireBrokenReason, WireCueState, WireProblem, WireWarning};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::actions::Action;
use super::controls::{self, Button, Size, Tick};
use super::icons::{self, Icon};
use super::status::{self, GAP, PAGE_MARGIN};
use super::window::{Do, View};
use crate::store::Store;
use crate::strings::Item;
use crate::{cues, strings};

/// What the footer counts: the rows of the list.
pub fn count(store: &Store) -> usize {
    rows(store).len()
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

/// What is wrong with `cue`, in words: a Fade with nothing ticked is told by the tabs it has.
pub fn problem(
    store: &Store,
    cue: &openlab_core::Cue,
    p: &WireProblem,
    label: strings::Label,
) -> String {
    match p {
        WireProblem::NothingToFade => {
            strings::nothing_to_fade(&super::inspector::fade_rate::ticking_tabs(store, cue))
        }
        _ => strings::problem(p, cue.kind.type_name(), label),
    }
}

/// Names an id in problem and warning text (WarningRows.labeler): a cue by number and name, a
/// patch, destination, list or stage by its name; never the id itself.
pub fn labeler(store: &Store) -> impl Fn(Item) -> String + '_ {
    move |item| {
        let ws = store.workspace();
        let cue = |id: CueId| {
            store.cue(id).map(|c| {
                strings::problems::cue_label(
                    c.number.as_deref(),
                    Some(cues::label(store, c).as_ref())
                        .filter(|l| *l != strings::kind(c.kind.type_name())),
                    strings::kind(c.kind.type_name()),
                )
            })
        };
        let named = |name: &str| (!name.is_empty()).then(|| name.to_owned());
        let found = match item {
            Item::Cue(id) => cue(id),
            Item::List(id) => ws
                .cue_lists
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.name.clone()),
            Item::Patch(id) => ws
                .patches
                .iter()
                .find(|p| p.id == id)
                .and_then(|p| named(&p.name)),
            Item::NetworkPatch(id) => ws
                .network_patches
                .iter()
                .find(|p| p.id == id)
                .and_then(|p| named(&p.name)),
            Item::MidiPatch(id) => ws
                .midi_patches
                .iter()
                .find(|p| p.id == id)
                .and_then(|p| named(&p.name)),
            Item::InputPatch(id) => ws
                .input_patches
                .iter()
                .find(|p| p.id == id)
                .and_then(|p| named(&p.name)),
            Item::Any(id) => cue(CueId(id))
                .or_else(|| {
                    ws.cue_lists
                        .iter()
                        .find(|l| l.id.0 == id)
                        .map(|l| l.name.clone())
                })
                .or_else(|| {
                    ws.patches
                        .iter()
                        .find(|p| p.id.0 == id)
                        .map(|p| p.name.clone())
                })
                .or_else(|| {
                    ws.network_patches
                        .iter()
                        .find(|p| p.id.0 == id)
                        .map(|p| p.name.clone())
                })
                .or_else(|| {
                    ws.midi_patches
                        .iter()
                        .find(|p| p.id.0 == id)
                        .map(|p| p.name.clone())
                })
                .or_else(|| {
                    ws.input_patches
                        .iter()
                        .find(|p| p.id.0 == id)
                        .map(|p| p.name.clone())
                })
                .or_else(|| {
                    ws.stages
                        .iter()
                        .find(|s| s.id.0 == id)
                        .map(|s| s.name.clone())
                }),
        };
        found.unwrap_or_else(|| strings::problems::UNKNOWN_ITEM.to_owned())
    }
}

/// A cue as a list row titles it: its number and name two spaces apart (WarningRows.cueTitle).
pub fn cue_title(store: &Store, cue: &openlab_core::Cue) -> String {
    let label = cues::label(store, cue);
    match cue.number.as_deref().filter(|n| !n.is_empty()) {
        Some(number) => format!("{number}  {label}"),
        None => label.into_owned(),
    }
}

/// Every row there is, hidden ones included (WarningRows.make): the cues with a problem in the
/// order of the lists, then the workspace's warnings and those that came while running, each
/// said once. A refusal to start a broken cue is told on that cue's row with how often it
/// happened; a warning that comes again is one row with its latest words and a count; a device's
/// notices are one row per device.
pub fn rows(store: &Store) -> Vec<Row> {
    let label = labeler(store);
    let notices: Vec<(&str, &WireWarning)> = store
        .warnings
        .iter()
        .map(|w| ("w", w))
        .chain(store.runtime_warnings.iter().map(|w| ("r", w)))
        .collect();
    let mut refusals: HashMap<CueId, usize> = HashMap::new();
    let mut repairs: HashMap<CueId, Vec<String>> = HashMap::new();
    let mut pictures: HashMap<CueId, String> = HashMap::new();
    for (_, w) in &notices {
        match w {
            WireWarning::CueBroken { cue } => *refusals.entry(*cue).or_default() += 1,
            WireWarning::Notice {
                code,
                cue: Some(cue),
                ..
            } => match code.as_str() {
                "load_repair" => repairs
                    .entry(*cue)
                    .or_default()
                    .push(strings::warning(w, &label)),
                "video_decode_failed" | "video_unplayable" => {
                    pictures.insert(*cue, strings::warning(w, &label));
                }
                _ => {}
            },
            _ => {}
        }
    }
    let mut folded: HashSet<CueId> = HashSet::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut walk = vec![];
    for list in store.workspace().cue_lists.iter().rev() {
        walk.extend(list.cues.iter().rev());
    }
    while let Some(cue) = walk.pop() {
        walk.extend(cue.children().iter().rev());
        let problems = store.problems(cue.id);
        let run = store.state(cue.id);
        let reason = run.reason;
        if problems.is_empty() && reason.is_none() {
            continue;
        }
        let mut reasons: Vec<String> = problems
            .iter()
            .map(|p| problem(store, cue, p, &label))
            .collect();
        if reason == Some(WireBrokenReason::DecodeFailed)
            && let Some(why) = pictures.get(&cue.id)
        {
            reasons.push(why.clone());
        } else if let Some(reason) = reason {
            reasons.push(strings::reason(reason, run.state).to_owned());
        }
        if let Some(told) = repairs.get(&cue.id) {
            reasons.extend(told.iter().cloned());
            folded.insert(cue.id);
        }
        if let Some(n) = refusals.get(&cue.id) {
            reasons.push(strings::problems::refused(*n));
        }
        rows.push(Row {
            key: format!("c:{}", cue.id),
            cue: Some(cue.id),
            // A cue paused by a lost device reads paused in the list, so its mark is not the cross.
            broken: run.state != WireCueState::Paused,
            title: cue_title(store, cue),
            detail: reasons.join("\n"),
            relink: problems
                .iter()
                .any(|p| matches!(p, WireProblem::MediaMissing { .. })),
        });
    }

    // A list that cannot read its timecode (its source not here, no readable code, code running
    // backwards): each of its cues with a timecode trigger on will not start, one row each.
    for list in &store.workspace().cue_lists {
        let Some(problem) = store.timecode_inputs.get(&list.id).and_then(|s| s.problem) else {
            continue;
        };
        let mut walk: Vec<&openlab_core::Cue> = list.cues.iter().rev().collect();
        while let Some(cue) = walk.pop() {
            walk.extend(cue.children().iter().rev());
            if cue.triggers.timecode.enabled {
                rows.push(Row {
                    key: format!("{TIMECODE_ROW}{}", cue.id),
                    cue: Some(cue.id),
                    broken: false,
                    title: cue_title(store, cue),
                    detail: strings::timecode::warning(&list.name, problem),
                    relink: false,
                });
            }
        }
    }

    // The other warnings, by key in the order each first came, the latest words and the count.
    let mut order: Vec<(String, Slot)> = Vec::new();
    let mut latest: HashMap<String, (&WireWarning, usize)> = HashMap::new();
    let mut devices: HashMap<String, (Vec<String>, HashMap<String, u64>)> = HashMap::new();
    let mut beyond: HashMap<String, (String, String)> = HashMap::new();
    for (prefix, w) in notices {
        // Told on the broken cue's own row, or past: the cue plays again.
        if let WireWarning::CueBroken { .. } = w {
            continue;
        }
        let WireWarning::Notice {
            code,
            cue,
            device,
            patch,
            count,
            ..
        } = w
        else {
            count_up(&mut order, &mut latest, same_key(prefix, w), w, 1);
            continue;
        };
        if matches!(code.as_str(), "video_decode_failed" | "video_unplayable") && cue.is_some() {
            continue;
        }
        if code == "load_repair"
            && let Some(cue) = cue
            && folded.contains(cue)
        {
            continue;
        }
        if code == "patch_no_system_output" {
            let key = "s:system-output".to_owned();
            if let std::collections::hash_map::Entry::Vacant(slot) = latest.entry(key.clone()) {
                order.push((key, Slot::SystemOutput));
                slot.insert((w, 1));
            }
            continue;
        }
        if let (Some(device), "patch_routing_beyond_device", Some(patch)) =
            (device, code.as_str(), patch)
        {
            let key = format!("b:{device}:{patch}");
            if let std::collections::hash_map::Entry::Vacant(slot) = beyond.entry(key.clone()) {
                let name = store
                    .workspace()
                    .patches
                    .iter()
                    .find(|p| p.id == *patch)
                    .map(|p| p.name.clone())
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| strings::problems::UNTITLED_PATCH.to_owned());
                order.push((key, Slot::Beyond));
                slot.insert((device.clone(), name));
            }
            continue;
        }
        // Effects on a patch's output that are not heard: `warnings` lists them while it is so.
        if prefix == "r"
            && cue.is_none()
            && patch.is_some()
            && strings::problems::output_effects(code).is_some()
        {
            continue;
        }
        if let Some(device) = device {
            if prefix == "r" && code == "device_lost" {
                continue;
            }
            let family = if code == "patch_device_missing" {
                "device_lost"
            } else {
                code.as_str()
            };
            let key = format!("d:{family}:{device}");
            if !devices.contains_key(&key) {
                order.push((key.clone(), Slot::Device(device.clone())));
            }
            let entry = devices.entry(key).or_default();
            entry.0.push(code.clone());
            entry.1.insert(code.clone(), count.unwrap_or(0));
            continue;
        }
        // A repeat told with how many times it happened since: the same row, counted up.
        let times = usize::try_from((*count).unwrap_or(1).clamp(1, 1_000_000)).unwrap_or(1);
        count_up(&mut order, &mut latest, same_key(prefix, w), w, times);
    }
    for (key, kind) in order {
        match kind {
            Slot::Device(name) => {
                let (codes, counts) = devices.get(&key).cloned().unwrap_or_default();
                let code = if codes.iter().any(|c| c == "device_lost") {
                    "device_lost".to_owned()
                } else {
                    codes.first().cloned().unwrap_or_default()
                };
                rows.push(Row {
                    key,
                    cue: None,
                    broken: false,
                    title: strings::problems::device_title(&middle_cut(&name, DEVICE_NAME)),
                    detail: strings::problems::device_detail(
                        &code,
                        counts.get(&code).copied().unwrap_or(0),
                    ),
                    relink: false,
                });
            }
            Slot::Beyond => {
                if let Some((device, patch)) = beyond.get(&key) {
                    rows.push(Row {
                        key,
                        cue: None,
                        broken: false,
                        title: strings::problems::device_title(&middle_cut(device, DEVICE_NAME)),
                        detail: strings::problems::patch_beyond(patch),
                        relink: false,
                    });
                }
            }
            Slot::SystemOutput => rows.push(Row {
                key,
                cue: None,
                broken: false,
                title: strings::problems::SYSTEM_OUTPUT_NONE_TITLE.to_owned(),
                detail: strings::problems::SYSTEM_OUTPUT_NONE.to_owned(),
                relink: false,
            }),
            Slot::Warning => {
                if let Some((w, count)) = latest.get(&key) {
                    rows.push(warning_row(store, &label, key, w, *count));
                }
            }
        }
    }
    // An output route that cannot be seen on this computer, and a stage whose mask cannot be read.
    let ws = store.workspace();
    for entry in &store.routes {
        use openlab_core::stage_link::RouteState;
        let why = match &entry.state {
            Some(RouteState::NoDisplay) => strings::problems::STAGE_NO_DISPLAY,
            Some(RouteState::DisplayMissing { .. }) => strings::problems::STAGE_DISPLAY_MISSING,
            Some(RouteState::Failed { .. }) => strings::problems::STAGE_FAILED,
            _ => continue,
        };
        let Some(route) = ws.routes.iter().find(|r| r.id == entry.route) else {
            continue;
        };
        rows.push(Row {
            key: format!("v:{}", entry.route),
            cue: None,
            broken: false,
            title: strings::problems::stage_title(&short_name(&route.name)),
            detail: why.to_owned(),
            relink: false,
        });
    }
    for entry in &store.stages {
        let (Some(why), Some(stage)) = (
            entry.mask_problem.as_deref(),
            ws.stages.iter().find(|s| s.id == entry.stage),
        ) else {
            continue;
        };
        if stage.mask.is_none() {
            continue;
        }
        let mut chars = why.chars();
        let detail: String = chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        rows.push(Row {
            key: format!("mask:{}", entry.stage),
            cue: None,
            broken: false,
            title: strings::problems::mask_title(&short_name(&stage.name)),
            detail,
            relink: entry.mask_missing,
        });
    }
    rows
}

/// A timecode row's key starts so; choosing one shows its cue's Triggers tab.
const TIMECODE_ROW: &str = "t:";

/// Shows the row's cue, on the tab its row is about.
fn choose(view: &mut View<'_>, row: &Row) {
    let Some(cue) = row.cue else {
        return;
    };
    if row.key.starts_with(TIMECODE_ROW)
        && let Some(kind) = view.doc.store.cue(cue).map(|c| c.kind.type_name())
    {
        view.win
            .inspector
            .open_for(kind, super::inspector::Tab::Triggers);
    }
    view.out.push(Do::Reveal(cue));
}

/// The most of a device's name a row's title shows, and of a stage's or route's.
const DEVICE_NAME: usize = 48;
const STAGE_NAME: usize = 24;

/// `text` cut in the middle to `limit` characters (WorkspaceSettingsModel.middleCut).
pub(super) fn middle_cut(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit || limit <= 2 {
        return text.to_owned();
    }
    let head = (limit - 1) / 2;
    let tail = limit - 1 - head;
    let mut out: String = chars.iter().take(head).collect();
    out.push('\u{2026}');
    out.extend(chars.iter().skip(chars.len().saturating_sub(tail)));
    out
}

/// A stage's or route's name cut at its end to 24 characters.
fn short_name(name: &str) -> String {
    if name.chars().count() > STAGE_NAME {
        let mut out: String = name.chars().take(STAGE_NAME - 1).collect();
        out.push('\u{2026}');
        out
    } else {
        name.to_owned()
    }
}

/// What a warning is kept apart by: its fields less how late it was and how often it came, so a
/// repeat is the same row.
fn same_key(prefix: &str, w: &WireWarning) -> String {
    let mut value = serde_json::to_value(w).unwrap_or_default();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("late_ms");
        fields.remove("count");
    }
    format!("{prefix}{value}")
}

/// Which kind of row a key stands for.
enum Slot {
    Warning,
    Device(String),
    Beyond,
    SystemOutput,
}

fn count_up<'w>(
    order: &mut Vec<(String, Slot)>,
    latest: &mut HashMap<String, (&'w WireWarning, usize)>,
    key: String,
    w: &'w WireWarning,
    times: usize,
) {
    if let Some(seen) = latest.get_mut(&key) {
        seen.0 = w;
        seen.1 += times;
    } else {
        order.push((key.clone(), Slot::Warning));
        latest.insert(key, (w, times));
    }
}

/// A workspace or runtime warning's row, `count` the times it came (WarningRows.warningRow).
fn warning_row(
    store: &Store,
    label: strings::Label,
    key: String,
    w: &WireWarning,
    count: usize,
) -> Row {
    let counted = |text: String| {
        if count == 1 {
            text
        } else {
            strings::problems::repeated(&text, count)
        }
    };
    let cue = match w {
        WireWarning::Notice { cue, .. } => *cue,
        WireWarning::NotInList { cue, .. }
        | WireWarning::UnknownCue { cue }
        | WireWarning::CueBroken { cue }
        | WireWarning::TriggerIgnored { cue, .. }
        | WireWarning::LoadIgnored { cue }
        | WireWarning::LateStart { cue, .. }
        | WireWarning::ChainLimit { cue, .. }
        | WireWarning::NoTarget { cue }
        | WireWarning::TargetMissing { cue, .. }
        | WireWarning::TargetWrongKind { cue, .. }
        | WireWarning::TargetNotRunning { cue, .. }
        | WireWarning::DevampIgnored { cue } => Some(*cue),
        _ => None,
    };
    // A warning about a cue reads as a broken cue's row: the cue as the title, what happened
    // under it. A cue gone from the workspace is never named by its id.
    if let Some(id) = cue {
        let found = store.cue(id);
        let title = found.map_or_else(
            || strings::problems::CUE_GONE.to_owned(),
            |c| cue_title(store, c),
        );
        let detail = [
            Some(counted(strings::warning_detail(w, label))),
            strings::named_detail(w),
        ];
        return Row {
            key,
            cue: found.map(|_| id),
            broken: false,
            title,
            detail: detail.into_iter().flatten().collect::<Vec<_>>().join("\n"),
            relink: false,
        };
    }
    Row {
        key,
        cue: None,
        broken: false,
        title: counted(strings::warning(w, label)),
        detail: strings::named_detail(w).unwrap_or_default(),
        relink: false,
    }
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
    job.wrap = egui::text::TextWrapping::truncate_at_width(right - left);
    let galley = painter.layout_job(job);
    let summary_rect = Rect::from_min_size(
        pos2(left, page.top() + PAGE_MARGIN),
        // AppKit's line for 13-point text is a point taller than egui's.
        vec2(right - left, Size::Regular.line() + 1.0),
    );
    painter.galley(summary_rect.min, galley, look.label);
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
    let locked = view.doc.show_mode() || view.doc.is_remote();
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
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(width, laid.height), Sense::hover());
                    let ui = &mut controls::keyed(ui, &row.key);
                    let response = ui.interact(rect, ui.scope_id().with("row"), Sense::click());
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
                    let text_x = cell + INSET + MARKER + INSET;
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
                        let at = Rect::from_min_size(pos2(text_x, y + SPACING), size);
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
        choose(view, &row.clone());
    }
    if inspect && let Some(row) = selected_row {
        choose(view, &row.clone());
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
