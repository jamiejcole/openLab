// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's questions, one at a time over the window they are about. Keys for GO and panic go on
//! working under them.

use eframe::egui::{self, Key, RichText, ScrollArea, TextEdit, Ui};
use openlab_core::protocol::RecoveryEntryInfo;
use openlab_core::{Cue, CueId, CueListId};

use super::controls::{Button, Size, Tick};
use super::theme::Look;
use crate::{paste, strings};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Something did not work, and it needs saying.
    Problem {
        title: &'static str,
        text: String,
    },
    QuitPlaying,
    ClosePlaying,
    Unsaved {
        name: String,
    },
    /// The file has a newer autosave.
    Recovery {
        path: String,
        name: String,
        modified_ms: i64,
    },
    /// The autosaves there are.
    Recover {
        entries: Vec<RecoveryEntryInfo>,
    },
    Renumber,
    LoadToTime,
    /// The cue to choose by its number; `playhead`: the cue standing by, for the button that
    /// takes it.
    SelectCue {
        playhead: Option<CueId>,
    },
    /// The cue to put the playhead on by its number.
    MovePlayhead,
    RenameList {
        list: CueListId,
    },
    DeleteList {
        list: CueListId,
        name: String,
        cues: usize,
    },
    /// What becomes of a QLab workspace's parts in the new workspace.
    QlabImport(Box<super::qlab_import::Choices>),
    /// Which properties of the copied cue go onto the selected cues.
    PasteProperties {
        source: Box<Cue>,
        count: usize,
        offered: Vec<(paste::Category, Vec<paste::Prop>)>,
        ticked: Vec<paste::Prop>,
    },
}

#[derive(Clone, Debug)]
pub struct Question {
    pub kind: Kind,
    /// What is typed, where something is.
    pub text: String,
    /// The second field.
    pub second: String,
    /// Why what was typed cannot be.
    pub problem: Option<&'static str>,
    /// An autosave whose Delete was pressed once.
    sure: Option<usize>,
    new: bool,
}

impl Question {
    pub fn new(kind: Kind) -> Self {
        Self::with(kind, String::new())
    }

    pub fn with(kind: Kind, text: String) -> Self {
        Self {
            kind,
            text,
            second: String::new(),
            problem: None,
            sure: None,
            new: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// Cancel, or a problem read.
    No,
    Yes,
    /// Unsaved changes: close without them.
    Discard,
    /// The autosave at this place of the list.
    OpenAutosave(usize),
    DeleteAutosave(usize),
    /// Select Cue's button that takes the playhead's cue.
    Playhead,
}

/// How wide a sheet is: an alert, a prompt, and the two that list choices.
fn width(kind: &Kind) -> f32 {
    match kind {
        Kind::QlabImport(_) => 720.0,
        Kind::PasteProperties { .. } => 700.0,
        Kind::Recover { .. } => 380.0,
        k if alert(k).is_some() => ALERT_WIDTH,
        _ => PROMPT_WIDTH,
    }
}

const ALERT_WIDTH: f32 = 260.0;
const PROMPT_WIDTH: f32 = 300.0;

/// The question as a sheet, as the macOS app shows one: hung from the top of the window under
/// its menu bar, over the window but not darkening it, and only its own buttons answer it. Esc
/// panics, as everywhere, and is its Cancel where it has one.
pub fn show(ctx: &egui::Context, question: &mut Question) -> Option<Reply> {
    let look = Look::of(ctx.global_style().visuals.dark_mode);
    let wide = width(&question.kind);
    let (side, top, bottom) = if alert(&question.kind).is_some() {
        (15, 20, 16)
    } else if matches!(question.kind, Kind::SelectCue { .. } | Kind::MovePlayhead) {
        (20, 30, 16)
    } else if matches!(question.kind, Kind::PasteProperties { .. }) {
        (20, 16, 16)
    } else if matches!(question.kind, Kind::QlabImport(_)) {
        (20, 18, 16)
    } else {
        (20, 20, 16)
    };
    let frame = egui::Frame::new()
        .fill(look.window)
        .stroke(egui::Stroke::new(1.0, look.line))
        .corner_radius(egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 10,
            se: 10,
        })
        .shadow(ctx.global_style().visuals.popup_shadow)
        .inner_margin(egui::Margin {
            left: side,
            right: side,
            top,
            bottom,
        });
    let area = egui::Modal::default_area(egui::Id::unique("question")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, super::window::MENU_BAR),
    );
    let escape = ctx.input(|i| i.key_pressed(Key::Escape));
    let modal = egui::Modal::new(egui::Id::unique("question"))
        .area(area)
        .frame(frame)
        .backdrop_color(egui::Color32::TRANSPARENT)
        .show(ctx, |ui| {
            ui.set_width(wide - 2.0 * f32::from(side));
            ui.spacing_mut().item_spacing.y = 8.0;
            contents(ui, question)
        });
    modal.inner.or_else(|| {
        // Esc is the Cancel of a question that has one; a click outside answers nothing.
        let cancel = match alert(&question.kind) {
            Some(spec) => spec.escape,
            None => (!matches!(question.kind, Kind::Problem { .. })).then_some(Reply::No),
        };
        if escape { cancel } else { None }
    })
}

/// An alert's words and buttons: the first button is the default, answered by Return; the
/// questions that stop or close something put Cancel first, so a stray Return does nothing.
struct AlertSpec {
    message: String,
    buttons: Vec<(&'static str, Reply)>,
    escape: Option<Reply>,
}

fn alert(kind: &Kind) -> Option<AlertSpec> {
    let cancel = (strings::CANCEL, Reply::No);
    Some(match kind {
        Kind::Problem { text, .. } => AlertSpec {
            message: text.clone(),
            buttons: vec![(strings::OK, Reply::No)],
            escape: None,
        },
        Kind::QuitPlaying | Kind::ClosePlaying => AlertSpec {
            message: if *kind == Kind::QuitPlaying {
                strings::QUIT_PLAYING
            } else {
                strings::CLOSE_PLAYING
            }
            .to_owned(),
            buttons: vec![cancel, (strings::STOP_AND_CLOSE, Reply::Yes)],
            escape: Some(Reply::No),
        },
        Kind::Unsaved { .. } => AlertSpec {
            message: strings::UNSAVED_TEXT.to_owned(),
            buttons: vec![
                (strings::SAVE, Reply::Yes),
                cancel,
                (strings::DONT_SAVE, Reply::Discard),
            ],
            escape: Some(Reply::No),
        },
        Kind::Recovery {
            name, modified_ms, ..
        } => AlertSpec {
            message: format!(
                "{}\n{}",
                strings::recovery_text(name),
                strings::ago(now_ms(), *modified_ms)
            ),
            buttons: vec![
                (strings::RECOVERY_RESTORE, Reply::Yes),
                cancel,
                (strings::RECOVERY_IGNORE, Reply::Discard),
            ],
            escape: Some(Reply::No),
        },
        Kind::DeleteList { cues, .. } => AlertSpec {
            message: strings::delete_list_text(*cues),
            buttons: vec![
                (strings::action(super::actions::Action::Delete), Reply::Yes),
                cancel,
            ],
            escape: Some(Reply::No),
        },
        _ => return None,
    })
}

/// The alert as AppKit lays it out: the app's icon, the title in bold, the words, then the
/// buttons: side by side with the default at the right when there are two, else one under the
/// other with the default at the top.
fn show_alert(ui: &mut Ui, title: &str, spec: &AlertSpec) -> Option<Reply> {
    let look = Look::from(ui);
    let width = ui.available_width();
    // The room between the parts is AppKit's, measured, not egui's.
    ui.spacing_mut().item_spacing.y = 0.0;
    let (icon, _) = ui.allocate_exact_size(egui::vec2(width, 64.0), egui::Sense::hover());
    if let Some(texture) = super::about::texture(ui.ctx()) {
        ui.painter().image(
            texture.id(),
            egui::Rect::from_min_size(icon.min + egui::vec2(5.0, 0.0), egui::vec2(64.0, 64.0)),
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
    ui.add_space(18.0);
    let text = |ui: &mut Ui, words: &str, font: egui::FontId| {
        let galley = ui.painter().layout(
            words.to_owned(),
            font,
            look.label,
            width - 2.0 * TEXT_INDENT,
        );
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, galley.size().y), egui::Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
        ui.painter()
            .galley(rect.min + egui::vec2(TEXT_INDENT, 0.0), galley, look.label);
    };
    text(ui, title, super::theme::bold(13.0));
    ui.add_space(10.0);
    text(ui, &spec.message, egui::FontId::proportional(13.0));
    ui.add_space(16.0);
    let mut reply = None;
    let button = |ui: &mut Ui, i: usize, name: &str, w: f32| {
        Button::new(name)
            .default_button(i == 0)
            .width(w)
            .height(ALERT_BUTTON)
            .show(ui)
            .clicked()
    };
    if spec.buttons.len() == 2 {
        let w = ((width - 8.0) / 2.0).floor();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = width - 2.0 * w;
            for i in [1, 0] {
                if let Some((name, answer)) = spec.buttons.get(i)
                    && button(ui, i, name, w)
                {
                    reply = Some(answer.clone());
                }
            }
        });
    } else {
        for (i, (name, answer)) in spec.buttons.iter().enumerate() {
            if i > 0 {
                ui.add_space(8.0);
            }
            if button(ui, i, name, width) {
                reply = Some(answer.clone());
            }
        }
    }
    if ui.input(|i| i.key_pressed(Key::Enter))
        && let Some((_, answer)) = spec.buttons.first()
    {
        reply = Some(answer.clone());
    }
    reply
}

/// How far the words stand in from the buttons' edges, and the buttons' height.
const TEXT_INDENT: f32 = 7.0;
const ALERT_BUTTON: f32 = 28.0;

fn title(kind: &Kind) -> String {
    match kind {
        Kind::Problem { title, .. } => (*title).to_owned(),
        Kind::QuitPlaying | Kind::ClosePlaying => strings::PLAYING_TITLE.to_owned(),
        Kind::Unsaved { name } => strings::unsaved_title(name),
        Kind::Recovery { .. } => strings::RECOVERY_TITLE.to_owned(),
        Kind::Recover { .. } => strings::RECOVER_TITLE.to_owned(),
        Kind::Renumber => strings::RENUMBER_TITLE.to_owned(),
        Kind::LoadToTime => strings::LOAD_TITLE.to_owned(),
        Kind::SelectCue { .. } => strings::SELECT_TITLE.to_owned(),
        Kind::MovePlayhead => strings::MOVE_PLAYHEAD_TITLE.to_owned(),
        Kind::RenameList { .. } => strings::RENAME_TITLE.to_owned(),
        Kind::DeleteList { name, .. } => strings::delete_list_title(name),
        Kind::QlabImport(_) => strings::settings::QLAB_TITLE.to_owned(),
        Kind::PasteProperties { source, count, .. } => {
            strings::paste_title(&source.display_name(), *count)
        }
    }
}

fn contents(ui: &mut Ui, question: &mut Question) -> Option<Reply> {
    if let Some(spec) = alert(&question.kind) {
        return show_alert(ui, &title(&question.kind), &spec);
    }
    if matches!(question.kind, Kind::SelectCue { .. } | Kind::MovePlayhead) {
        return cue_prompt(ui, question);
    }
    if let Kind::PasteProperties { .. } = question.kind {
        let enter = ui.input(|i| i.key_pressed(Key::Enter));
        let mut reply = None;
        paste_properties(ui, question, &mut reply, enter);
        return reply;
    }
    if let Kind::QlabImport(choices) = &mut question.kind {
        return super::qlab_import::contents(ui, choices);
    }
    let heading =
        egui::Label::new(RichText::new(title(&question.kind)).font(super::theme::bold(13.0)));
    ui.add(heading);
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    let mut reply = None;
    let kind = question.kind.clone();
    match &kind {
        Kind::Recover { entries } => recover(ui, question, entries, &mut reply),
        Kind::Renumber => {
            field(ui, question, strings::RENUMBER_START, false);
            field(ui, question, strings::RENUMBER_STEP, true);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::LoadToTime => {
            field(ui, question, strings::LOAD_TIME, false);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::RenameList { .. } => {
            field(ui, question, strings::LIST_NAME, false);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::Problem { .. }
        | Kind::QuitPlaying
        | Kind::ClosePlaying
        | Kind::Unsaved { .. }
        | Kind::Recovery { .. }
        | Kind::DeleteList { .. }
        | Kind::SelectCue { .. }
        | Kind::MovePlayhead => {}
        Kind::QlabImport(_) => {}
        Kind::PasteProperties { .. } => {}
    }
    reply
}

/// The cue number sheet as the macOS app's: a close button in the corner, the field and the one
/// button under it at the right, 170 points each. Its title is the sheet's, so not drawn.
fn cue_prompt(ui: &mut Ui, question: &mut Question) -> Option<Reply> {
    let look = Look::from(ui);
    let width = ui.available_width();
    let inner = ui.max_rect();
    let mut reply = None;
    // The corner button sits 8 and 6 points in from the sheet's edge, inside its margin.
    let corner = egui::Rect::from_min_size(
        inner.min - egui::vec2(20.0 - 8.0, 30.0 - 6.0),
        egui::vec2(16.0, 16.0),
    );
    // A child, so the corner outside the margin does not move the sheet.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(corner));
    let close = Button::icon("field-clear", strings::PROMPT_CLOSE)
        .bezel(super::controls::Bezel::Borderless)
        .show(&mut child)
        .clicked();
    if close {
        reply = Some(Reply::No);
    }
    ui.spacing_mut().item_spacing = egui::vec2(8.0, 10.0);
    let label = strings::SELECT_PROMPT;
    // As AppKit's sheet, it grows when the words and the field need more than its width.
    let width = width
        .max(super::controls::text_width(ui, label, Size::Regular).ceil() + 8.0 + PROMPT_FIELD);
    let height = Size::Regular.field_height();
    let right = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(width, height), right, |ui| {
        let field = super::controls::field(
            ui,
            &mut question.text,
            PROMPT_FIELD,
            Size::Regular,
            label,
            "",
        );
        if question.new {
            field.request_focus();
            question.new = false;
        }
        ui.label(egui::RichText::new(label).color(look.label));
    });
    if let Some(problem) = question.problem {
        ui.label(RichText::new(problem).color(look.red));
    }
    let moving = question.kind == Kind::MovePlayhead;
    let button = Button::new(if moving {
        strings::PROMPT_MOVE
    } else {
        strings::PROMPT_SELECT
    })
    .default_button(true)
    .width(PROMPT_FIELD);
    let size = button.fitting(ui);
    // AppKit's ten points run between the bezels' edges, not the rows'.
    ui.add_space(-5.0);
    ui.allocate_ui_with_layout(egui::vec2(width, size.y), right, |ui| {
        if button.show(ui).clicked() {
            reply = Some(Reply::Yes);
        }
    });
    if let Kind::SelectCue { playhead } = &question.kind {
        // A rule under the button, then "or" and the button that takes the playhead's cue.
        ui.add_space(5.0);
        let (rule, _) = ui.allocate_exact_size(egui::vec2(width, 1.0), egui::Sense::hover());
        ui.painter().rect_filled(rule, 0.0, look.line);
        ui.add_space(5.0);
        let available = playhead.is_some();
        let take = Button::new(strings::PROMPT_PLAYHEAD).width(PROMPT_FIELD);
        let size = take.fitting(ui);
        ui.allocate_ui_with_layout(egui::vec2(width, size.y), right, |ui| {
            let pressed = ui
                .add_enabled_ui(available, |ui| take.show(ui).clicked())
                .inner;
            ui.label(egui::RichText::new(strings::PROMPT_OR).color(look.label));
            if pressed || (available && ui.input(|i| i.modifiers.command && i.key_pressed(Key::P)))
            {
                reply = Some(Reply::Playhead);
            }
        });
    }
    if ui.input(|i| i.key_pressed(Key::Enter)) {
        reply = Some(Reply::Yes);
    }
    reply
}

const PROMPT_FIELD: f32 = 170.0;

/// The paste sheet as the macOS app's: its title, the ticks in one bordered list, each category
/// a tick of its own over its properties, a column beside it, Cancel at the left and Paste at
/// the right.
fn paste_properties(ui: &mut Ui, question: &mut Question, reply: &mut Option<Reply>, enter: bool) {
    let title = title(&question.kind);
    let Kind::PasteProperties {
        offered, ticked, ..
    } = &mut question.kind
    else {
        return;
    };
    let look = Look::from(ui);
    let width = ui.available_width();
    let top = ui.max_rect().top();
    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
    // One line, cut at its end as AppKit's title when the cue's name is long.
    let mut job = egui::text::LayoutJob::simple_singleline(
        title.clone(),
        super::theme::semibold(13.0),
        look.label,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, galley.size().y), egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &title));
    ui.painter().galley(rect.min, galley, look.label);
    ui.add_space(10.0);
    let button = Button::new(strings::PASTE_APPLY).width(PASTE_BUTTON);
    let button_height = button.fitting(ui).y;
    // The sheet is 440 points tall: what its title, buttons and margins leave is the list's.
    let list_height =
        (PASTE_HEIGHT - PASTE_MARGIN * 2.0 - (ui.cursor().top() - top) - 14.0 - button_height)
            .max(80.0);
    let list_width = width - PASTE_SIDE - 10.0;
    let (area, _) = ui.allocate_exact_size(egui::vec2(width, list_height), egui::Sense::hover());
    let list = egui::Rect::from_min_size(area.min, egui::vec2(list_width, list_height));
    ui.painter().rect_stroke(
        list,
        0.0,
        egui::Stroke::new(1.0, look.line),
        egui::StrokeKind::Inside,
    );
    let mut inside = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(1.0)));
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut inside, |ui| {
            // AppKit's rows are 22 points apart: a 20-point row (the box with two points above
            // and below) and two between.
            ui.spacing_mut().item_spacing.y = 2.0;
            let row_width = ui.available_width();
            let line = egui::Layout::left_to_right(egui::Align::Center);
            ui.add_space(6.0);
            for (n, (category, props)) in offered.iter().enumerate() {
                if n > 0 {
                    ui.add_space(10.0 - ui.spacing().item_spacing.y);
                }
                let count = props.iter().filter(|p| ticked.contains(p)).count();
                let tick = match count {
                    0 => Tick::Off,
                    c if c == props.len() => Tick::On,
                    _ => Tick::Mixed,
                };
                let name = strings::paste_category(*category);
                let flip = ui
                    .allocate_ui_with_layout(egui::vec2(row_width, 20.0), line, |ui| {
                        ui.add_space(8.0 + 4.0);
                        category_tick(ui, tick, name, &look)
                    })
                    .inner;
                if flip {
                    ticked.retain(|p| !props.contains(p));
                    if tick != Tick::On {
                        ticked.extend(props.iter().copied());
                    }
                }
                for prop in props {
                    let on = ticked.contains(prop);
                    let clicked = ui
                        .allocate_ui_with_layout(egui::vec2(row_width, 20.0), line, |ui| {
                            ui.add_space(8.0 + 20.0 + 4.0);
                            let tick = if on { Tick::On } else { Tick::Off };
                            super::controls::check(
                                ui,
                                tick,
                                strings::paste_property(*prop),
                                Size::Regular,
                            )
                            .clicked()
                        })
                        .inner;
                    if clicked {
                        ticked.retain(|p| p != prop);
                        if !on {
                            ticked.push(*prop);
                        }
                    }
                }
            }
            ui.add_space(6.0);
        });
    let side = egui::Rect::from_min_size(
        egui::pos2(list.right() + 10.0, list.top()),
        egui::vec2(PASTE_SIDE, list_height),
    );
    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(side));
    column.spacing_mut().item_spacing.y = 6.0;
    let small = |name| Button::new(name).size(Size::Small);
    if small(strings::TICK_ALL).show(&mut column).clicked() {
        *ticked = offered
            .iter()
            .flat_map(|(_, props)| props.iter().copied())
            .collect();
    }
    if small(strings::TICK_NONE).show(&mut column).clicked() {
        ticked.clear();
    }
    let any = !ticked.is_empty();
    ui.add_space(14.0);
    let right = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(width, button_height), right, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let paste = ui
            .add_enabled_ui(any, |ui| {
                Button::new(strings::PASTE_APPLY)
                    .default_button(true)
                    .width(PASTE_BUTTON)
                    .show(ui)
                    .clicked()
            })
            .inner;
        if paste {
            *reply = Some(Reply::Yes);
        }
        ui.add_space(width - 2.0 * PASTE_BUTTON);
        if Button::new(strings::CANCEL)
            .width(PASTE_BUTTON)
            .show(ui)
            .clicked()
        {
            *reply = Some(Reply::No);
        }
    });
    if enter && any {
        *reply = Some(Reply::Yes);
    }
}

/// A category's tick: its box, and its name in bold; a click on either flips it.
fn category_tick(ui: &mut Ui, tick: Tick, name: &str, look: &Look) -> bool {
    let font = super::theme::bold(13.0);
    let words = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font, look.label);
    let mark = super::controls::check(ui, tick, "", Size::Regular);
    mark.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, true, tick != Tick::Off, name)
    });
    ui.add_space(6.0);
    let (rect, text) = ui.allocate_exact_size(
        egui::vec2(words.size().x, mark.rect.height()),
        egui::Sense::click(),
    );
    ui.painter().galley(
        egui::pos2(rect.left(), rect.center().y - words.size().y / 2.0),
        words,
        look.label,
    );
    mark.clicked() || text.clicked()
}

const PASTE_HEIGHT: f32 = 440.0;
const PASTE_MARGIN: f32 = 16.0;
const PASTE_SIDE: f32 = 220.0;
const PASTE_BUTTON: f32 = 90.0;

fn buttons(ui: &mut Ui, reply: &mut Option<Reply>, all: &[(&str, Reply)]) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for (name, answer) in all {
            let button = egui::Button::new(*name).min_size(egui::vec2(76.0, 26.0));
            if ui.add(button).clicked() {
                *reply = Some(answer.clone());
            }
        }
    });
}

fn confirm(ui: &mut Ui, question: &Question, reply: &mut Option<Reply>, enter: bool) {
    if let Some(problem) = question.problem {
        ui.label(RichText::new(problem).color(Look::from(ui).red));
    }
    buttons(
        ui,
        reply,
        &[(strings::OK, Reply::Yes), (strings::CANCEL, Reply::No)],
    );
    if enter {
        *reply = Some(Reply::Yes);
    }
}

fn field(ui: &mut Ui, question: &mut Question, name: &str, second: bool) {
    ui.horizontal(|ui| {
        ui.label(name);
        let text = if second {
            &mut question.second
        } else {
            &mut question.text
        };
        let response = ui.add(TextEdit::singleline(text).desired_width(200.0));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
        if question.new && !second {
            response.request_focus();
            question.new = false;
        }
    });
}

fn recover(
    ui: &mut Ui,
    question: &mut Question,
    entries: &[RecoveryEntryInfo],
    reply: &mut Option<Reply>,
) {
    if entries.is_empty() {
        ui.label(strings::RECOVER_NONE);
    } else {
        ui.label(strings::RECOVER_TEXT);
    }
    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        for (i, entry) in entries.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(210.0);
                    let name = entry.show_name.as_deref().unwrap_or(strings::UNTITLED);
                    ui.add(egui::Label::new(name).truncate());
                    if let Some(ms) = entry.modified_ms {
                        let ago = strings::ago(now_ms(), ms);
                        ui.label(RichText::new(ago).size(12.0).weak());
                    }
                });
                if ui.button(strings::RECOVER_OPEN).clicked() {
                    *reply = Some(Reply::OpenAutosave(i));
                }
                // Gone for good: pressed twice.
                let sure = question.sure == Some(i);
                let name = if sure {
                    strings::RECOVER_DELETE_SURE
                } else {
                    strings::RECOVER_DELETE
                };
                if ui.button(name).clicked() {
                    if sure {
                        question.sure = None;
                        *reply = Some(Reply::DeleteAutosave(i));
                    } else {
                        question.sure = Some(i);
                    }
                }
            });
            ui.separator();
        }
    });
    buttons(ui, reply, &[(strings::OK, Reply::No)]);
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}
