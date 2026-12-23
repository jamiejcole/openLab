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
    /// Close a workspace in Show Mode that plays nothing and has no close cue to offer.
    CloseShowMode {
        name: String,
    },
    /// Quit while a workspace is in Show Mode, none of those asking anything else plays.
    QuitShowMode,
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
    /// The cues to renumber: those chosen in the window it was asked from.
    Renumber {
        cues: Vec<CueId>,
    },
    /// The cue to choose by its number; `standby`: a cue stands by, for the button that takes the
    /// playhead's.
    SelectCue {
        standby: bool,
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
        /// Another person can edit the show now, so it cannot be undone for sure.
        last: bool,
    },
    /// Cues to delete that nobody could bring back, as another person can edit the show now, and
    /// the list window they were chosen in.
    DeleteForGood {
        cues: Vec<CueId>,
        window: Option<u64>,
    },
    /// A stage cues are on, with their names: asked over the settings window ([`sheet`]).
    DeleteStage {
        name: String,
        cues: Vec<String>,
    },
    /// Whether to delete a template: asked over the window that manages them ([`sheet`]).
    DeleteTemplate {
        name: String,
    },
    /// Whether to replace a template: asked over the save sheet ([`sheet`]).
    ReplaceTemplate {
        name: String,
    },
    /// The sheet that saves the workspace as a template; the name is the question's text.
    SaveTemplate(Box<super::templates::Saver>),
    /// Whether to run the open cue of the workspace that just opened.
    OpenCue {
        cue: CueId,
        number: String,
        workspace: String,
    },
    /// Whether to run the close cue of the workspace about to close; `playing` and `show_mode`
    /// say so in the question, which stands in for the playing confirmation.
    CloseCue {
        cue: CueId,
        number: String,
        workspace: String,
        playing: bool,
        show_mode: bool,
    },
    /// What becomes of a QLab workspace's parts in the new workspace.
    QlabImport(Box<super::qlab_import::Choices>),
    /// Which of several files of one name a missing file's cue should use.
    MissingFile(Box<super::missing_files::Choice>),
    /// What was dropped or changed in the workspace that was just made from a QLab one.
    QlabNotes(Box<super::qlab_import::Notes>),
    /// Which properties of the copied cue go onto the selected cues.
    PasteProperties {
        source: Box<Cue>,
        /// The cues they go onto: those chosen in the window it was asked from.
        targets: Vec<CueId>,
        offered: Vec<(paste::Category, Vec<paste::Prop>)>,
        ticked: Vec<paste::Prop>,
        /// The set last pasted, for the quick set that ticks it again.
        previous: Vec<paste::Prop>,
        /// The quick set the sheet opens with, kept for the next sheets.
        default: paste::Preset,
        /// The row Up, Down and Space act on.
        highlighted: usize,
    },
}

#[derive(Clone, Debug)]
pub struct Question {
    pub kind: Kind,
    /// What is typed, where something is.
    pub text: String,
    /// The second field.
    pub second: String,
    /// What stands before and after the numbers a renumbering gives.
    pub prefix: String,
    pub suffix: String,
    /// Why what was typed cannot be.
    pub problem: Option<&'static str>,
    /// An autosave whose Delete was pressed once.
    sure: Option<usize>,
    new: bool,
}

impl Question {
    /// The sheet takes the keys itself: Space, the arrows and its quick sets' letters.
    pub fn takes_keys(&self) -> bool {
        matches!(self.kind, Kind::PasteProperties { .. })
    }

    /// It is asked because another person can edit the show now.
    pub fn is_final_delete(&self) -> bool {
        matches!(
            self.kind,
            Kind::DeleteForGood { .. } | Kind::DeleteList { last: true, .. }
        )
    }

    pub fn new(kind: Kind) -> Self {
        Self::with(kind, String::new())
    }

    pub fn with(kind: Kind, text: String) -> Self {
        Self {
            kind,
            text,
            second: String::new(),
            prefix: String::new(),
            suffix: String::new(),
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
    /// The file at this place of a Find Missing Files choice.
    UseFile(usize),
    /// The conversion notes' Save Notes button: the sheet stays.
    SaveNotes,
}

/// How wide a sheet is: an alert, a prompt, and the two that list choices.
fn width(kind: &Kind) -> f32 {
    match kind {
        Kind::QlabImport(_) => 720.0,
        Kind::QlabNotes(_) => 620.0,
        Kind::MissingFile(_) => 520.0,
        Kind::PasteProperties { .. } => 700.0,
        Kind::Recover { .. } => 380.0,
        Kind::SaveTemplate(_) => super::templates::SAVE_WIDTH,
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
    } else if matches!(question.kind, Kind::QlabImport(_) | Kind::QlabNotes(_)) {
        (20, 18, 16)
    } else if matches!(question.kind, Kind::MissingFile(_) | Kind::SaveTemplate(_)) {
        (20, 16, 16)
    } else {
        (20, 20, 16)
    };
    let frame = sheet_frame(ctx, &look).inner_margin(egui::Margin {
        left: side,
        right: side,
        top,
        bottom,
    });
    let area = egui::Modal::default_area(egui::Id::unique("question")).anchor(
        egui::Align2::CENTER_TOP,
        egui::vec2(0.0, super::window::MENU_BAR),
    );
    // Esc is the replace question's while that is up over the save sheet.
    let covered = matches!(&question.kind, Kind::SaveTemplate(s) if s.is_asking());
    let escape = !covered && ctx.input(|i| i.key_pressed(Key::Escape));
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

/// A sheet's face: the window's colour, its lower corners rounded, over a shadow.
fn sheet_frame(ctx: &egui::Context, look: &Look) -> egui::Frame {
    egui::Frame::new()
        .fill(look.window)
        .stroke(egui::Stroke::new(1.0, look.line))
        .corner_radius(egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 10,
            se: 10,
        })
        .shadow(ctx.global_style().visuals.popup_shadow)
}

/// An alert as a sheet of the window whose inside is `window`, hung from its top. The window
/// behind it is its caller's to block.
pub fn sheet(ctx: &egui::Context, window: egui::Rect, kind: &Kind) -> Option<Reply> {
    let spec = alert(kind)?;
    let look = Look::of(ctx.global_style().visuals.dark_mode);
    let reply = egui::Area::new(egui::Id::unique("sheet"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_TOP)
        .fixed_pos(window.center_top())
        .show(ctx, |ui| {
            let margin = egui::Margin {
                left: 15,
                right: 15,
                top: 20,
                bottom: 16,
            };
            let frame = sheet_frame(ctx, &look).inner_margin(margin);
            frame
                .show(ui, |ui| {
                    ui.set_width(ALERT_WIDTH - 30.0);
                    show_alert(ui, &title(kind), &spec)
                })
                .inner
        })
        .inner;
    let escape = ctx.input(|i| i.key_pressed(Key::Escape));
    reply.or(if escape { spec.escape } else { None })
}

/// An alert's words and buttons: the first button is the default, answered by Return, unless it
/// is Cancel: the questions that stop or close something put Cancel first, which leaves no
/// default (as NSAlert gives a first Cancel Escape, not Return), so a stray Return does nothing.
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
        // As while playing: Cancel first, so a stray Return keeps the show up.
        Kind::CloseShowMode { .. } => AlertSpec {
            message: strings::CLOSE_SHOW_MODE.to_owned(),
            buttons: vec![cancel, (strings::CLOSE_WORKSPACE, Reply::Yes)],
            escape: Some(Reply::No),
        },
        Kind::QuitShowMode => AlertSpec {
            message: strings::QUIT_SHOW_MODE.to_owned(),
            buttons: vec![cancel, (strings::QUIT, Reply::Yes)],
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
        // Cancel first: a stray key must not lose cues for good.
        Kind::DeleteForGood { .. } | Kind::DeleteList { last: true, .. } => AlertSpec {
            message: if matches!(kind, Kind::DeleteForGood { .. }) {
                strings::collab::DELETE_FINAL
            } else {
                strings::collab::DELETE_LIST_FINAL
            }
            .to_owned(),
            buttons: vec![
                cancel,
                (strings::action(super::actions::Action::Delete), Reply::Yes),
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
        // Cancel first: a stray Return keeps the stage.
        Kind::DeleteStage { cues, .. } => AlertSpec {
            message: strings::settings::delete_stage_text(cues),
            buttons: vec![
                cancel,
                (strings::action(super::actions::Action::Delete), Reply::Yes),
            ],
            escape: Some(Reply::No),
        },
        // Cancel first: Return, which may be the show's, deletes nothing; nor does Esc, the
        // panic's, take the question away.
        Kind::DeleteTemplate { name } => AlertSpec {
            message: strings::templates::delete_text(name),
            buttons: vec![
                cancel,
                (strings::action(super::actions::Action::Delete), Reply::Yes),
            ],
            escape: None,
        },
        Kind::ReplaceTemplate { name } => AlertSpec {
            message: strings::templates::replace_text(name),
            buttons: vec![(strings::templates::REPLACE, Reply::Yes), cancel],
            escape: Some(Reply::No),
        },
        // As the save question: the action first, the way out without it, Cancel.
        Kind::CloseCue {
            playing, show_mode, ..
        } => {
            let mut message = strings::CLOSE_CUE_TEXT.to_owned();
            for (on, words) in [
                (*playing, strings::CLOSE_CUE_PLAYING),
                (*show_mode, strings::CLOSE_CUE_SHOW_MODE),
            ] {
                if on {
                    message.push(' ');
                    message.push_str(words);
                }
            }
            AlertSpec {
                message,
                buttons: vec![
                    (strings::CLOSE_CUE_RUN, Reply::Yes),
                    (strings::CLOSE_CUE_SKIP, Reply::Discard),
                    cancel,
                ],
                escape: Some(Reply::No),
            }
        }
        // Don't Run is the default: a stray Return starts nothing.
        Kind::OpenCue { .. } => AlertSpec {
            message: strings::OPEN_CUE_TEXT.to_owned(),
            buttons: vec![
                (strings::OPEN_CUE_SKIP, Reply::No),
                (strings::OPEN_CUE_RUN, Reply::Yes),
            ],
            escape: Some(Reply::No),
        },
        _ => return None,
    })
}

/// The alert as AppKit lays it out: the app's icon, the title in bold, the words, then the
/// buttons in NSAlert's order and places.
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
    let has_default = spec
        .buttons
        .first()
        .is_some_and(|(name, _)| *name != strings::CANCEL);
    let button = |ui: &mut Ui, i: usize, name: &str, w: f32| {
        Button::new(name)
            .default_button(i == 0 && has_default)
            .width(w)
            .height(ALERT_BUTTON)
            .show(ui)
            .clicked()
    };
    // NSAlert's order (measured): the buttons in turn, a Cancel last; two whose titles fit half
    // the width stand side by side from the right, else one under the other from the top.
    let (cancels, others): (Vec<_>, Vec<_>) = spec
        .buttons
        .iter()
        .enumerate()
        .partition(|(_, (name, _))| *name == strings::CANCEL);
    let order: Vec<_> = others.into_iter().chain(cancels).collect();
    let half = ((width - 8.0) / 2.0).floor();
    let fits = |name: &str| Button::new(name).height(ALERT_BUTTON).fitting(ui).x <= half;
    if order.len() == 2 && order.iter().all(|(_, (name, _))| fits(name)) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = width - 2.0 * half;
            for (i, (name, answer)) in order.iter().rev() {
                if button(ui, *i, name, half) {
                    reply = Some(answer.clone());
                }
            }
        });
    } else {
        for (n, (i, (name, answer))) in order.iter().enumerate() {
            if n > 0 {
                ui.add_space(6.0);
            }
            if button(ui, *i, name, width) {
                reply = Some(answer.clone());
            }
        }
    }
    if has_default
        && return_pressed(ui)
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
        Kind::CloseShowMode { name } => strings::close_show_mode_title(name),
        Kind::QuitShowMode => strings::QUIT_SHOW_MODE_TITLE.to_owned(),
        Kind::Unsaved { name } => strings::unsaved_title(name),
        Kind::Recovery { .. } => strings::RECOVERY_TITLE.to_owned(),
        Kind::Recover { .. } => strings::RECOVER_TITLE.to_owned(),
        Kind::Renumber { .. } => strings::RENUMBER_TITLE.to_owned(),
        Kind::SelectCue { .. } => strings::SELECT_TITLE.to_owned(),
        Kind::MovePlayhead => strings::MOVE_PLAYHEAD_TITLE.to_owned(),
        Kind::RenameList { .. } => strings::RENAME_TITLE.to_owned(),
        Kind::DeleteList { name, .. } => strings::delete_list_title(name),
        Kind::DeleteForGood { cues, .. } => strings::collab::delete_title(cues.len()),
        Kind::DeleteStage { name, .. } => strings::settings::delete_stage_title(name),
        Kind::DeleteTemplate { .. } => strings::templates::DELETE_TITLE.to_owned(),
        Kind::ReplaceTemplate { .. } => strings::templates::REPLACE_TITLE.to_owned(),
        Kind::SaveTemplate(_) => strings::templates::SAVE_TITLE.to_owned(),
        Kind::OpenCue {
            number, workspace, ..
        } => strings::open_cue_title(number, workspace),
        Kind::CloseCue {
            number, workspace, ..
        } => strings::close_cue_title(number, workspace),
        Kind::QlabImport(_) => strings::settings::QLAB_TITLE.to_owned(),
        Kind::QlabNotes(_) => strings::settings::QLAB_NOTES_TITLE.to_owned(),
        Kind::MissingFile(_) => strings::settings::MISSING_TITLE.to_owned(),
        Kind::PasteProperties {
            source, targets, ..
        } => strings::paste_title(&paste_label(source), targets.len()),
    }
}

/// Return answers a sheet, unless a pop-up of it is open: its menu has the key. Read before the
/// pop-up is drawn, which closes it.
pub(super) fn return_pressed(ui: &Ui) -> bool {
    !super::controls::menu_open(ui.ctx()) && ui.input(|i| i.key_pressed(Key::Enter))
}

fn contents(ui: &mut Ui, question: &mut Question) -> Option<Reply> {
    if let Some(spec) = alert(&question.kind) {
        return show_alert(ui, &title(&question.kind), &spec);
    }
    if matches!(question.kind, Kind::SelectCue { .. } | Kind::MovePlayhead) {
        return cue_prompt(ui, question);
    }
    if let Kind::PasteProperties { .. } = question.kind {
        let enter = return_pressed(ui);
        let mut reply = None;
        paste_properties(ui, question, &mut reply, enter);
        return reply;
    }
    if let Kind::QlabImport(choices) = &mut question.kind {
        return super::qlab_import::contents(ui, choices);
    }
    if let Question {
        kind: Kind::SaveTemplate(saver),
        text,
        new,
        ..
    } = question
    {
        return super::templates::save_sheet(ui, saver, text, new);
    }
    if let Kind::QlabNotes(notes) = &question.kind {
        return super::qlab_import::notes(ui, notes);
    }
    if let Kind::MissingFile(choice) = &mut question.kind {
        return super::missing_files::choice(ui, choice);
    }
    let heading =
        egui::Label::new(RichText::new(title(&question.kind)).font(super::theme::bold(13.0)));
    ui.add(heading);
    let enter = return_pressed(ui);
    let mut reply = None;
    let kind = question.kind.clone();
    match &kind {
        Kind::Recover { entries } => recover(ui, question, entries, &mut reply),
        Kind::Renumber { .. } => {
            renumber(ui, question);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::RenameList { .. } => {
            let Question { text, new, .. } = question;
            field(ui, strings::LIST_NAME, None, 200.0, text, new);
            confirm(ui, question, &mut reply, enter);
        }
        Kind::Problem { .. }
        | Kind::QuitPlaying
        | Kind::ClosePlaying
        | Kind::CloseShowMode { .. }
        | Kind::QuitShowMode
        | Kind::Unsaved { .. }
        | Kind::Recovery { .. }
        | Kind::DeleteList { .. }
        | Kind::DeleteForGood { .. }
        | Kind::DeleteStage { .. }
        | Kind::OpenCue { .. }
        | Kind::CloseCue { .. }
        | Kind::SelectCue { .. }
        | Kind::MovePlayhead => {}
        Kind::QlabImport(_) | Kind::QlabNotes(_) | Kind::MissingFile(_) => {}
        Kind::PasteProperties { .. } => {}
        Kind::SaveTemplate(_) | Kind::DeleteTemplate { .. } | Kind::ReplaceTemplate { .. } => {}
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
            super::cue_list::select_all(ui.ctx(), field.id);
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
    if let Kind::SelectCue { standby } = question.kind {
        // A rule under the button, then "or" and the button that takes the playhead's cue.
        ui.add_space(5.0);
        let (rule, _) = ui.allocate_exact_size(egui::vec2(width, 1.0), egui::Sense::hover());
        ui.painter().rect_filled(rule, 0.0, look.line);
        ui.add_space(5.0);
        let take = Button::new(strings::PROMPT_PLAYHEAD).width(PROMPT_FIELD);
        let size = take.fitting(ui);
        // "or" at the leading edge and the button after it, as the Mac's row.
        let left = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(egui::vec2(width, size.y), left, |ui| {
            ui.label(egui::RichText::new(strings::PROMPT_OR).color(look.label));
            let pressed = ui
                .add_enabled_ui(standby, |ui| take.show(ui).clicked())
                .inner;
            if pressed || (standby && ui.input(|i| i.modifiers.command && i.key_pressed(Key::P))) {
                reply = Some(Reply::Playhead);
            }
        });
    }
    if return_pressed(ui) {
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
        offered,
        ticked,
        previous,
        default,
        highlighted,
        ..
    } = &mut question.kind
    else {
        return;
    };
    let visible: Vec<paste::Prop> = offered
        .iter()
        .flat_map(|(_, props)| props.iter().copied())
        .collect();
    let rows_in_all: usize = offered.iter().map(|(_, props)| 1 + props.len()).sum();
    // The sheet's own keys: Up and Down move the highlight, Space ticks its row, a quick set's key
    // flips its boxes.
    let (up, down, space, quick) = ui.input(|i| {
        let plain = i.modifiers.is_none();
        (
            plain && i.key_pressed(Key::ArrowUp),
            plain && i.key_pressed(Key::ArrowDown),
            plain && i.key_pressed(Key::Space),
            paste::Preset::ALL
                .into_iter()
                .find(|p| plain && i.key_pressed(p.key())),
        )
    });
    if up {
        *highlighted = highlighted.saturating_sub(1);
    }
    if down {
        *highlighted = (*highlighted + 1).min(rows_in_all.saturating_sub(1));
    }
    if let Some(preset) = quick {
        *ticked = preset.toggled(ticked, &visible, previous);
    }
    let moved = up || down || space;
    let space_on = space.then_some(*highlighted);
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
    // A list longer than the sheet shows its scroller, AppKit's legacy one: 15 points across
    // beside the rows, its knob always drawn (PastePropertiesSheet.swift:105).
    inside.spacing_mut().scroll = egui::style::ScrollStyle {
        bar_width: 8.0,
        bar_inner_margin: 4.0,
        bar_outer_margin: 3.0,
        foreground_color: true,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        fade: egui::style::ScrollFadeStyle {
            strength: 0.0,
            ..Default::default()
        },
        ..egui::style::ScrollStyle::solid()
    };
    // AppKit's grey knob in each appearance; the scroll area draws it in the widgets' ink.
    let knob = egui::Color32::from_gray(if look.dark { 149 } else { 124 });
    let widgets = &mut inside.visuals_mut().widgets;
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        widget.fg_stroke.color = knob;
    }
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut inside, |ui| {
            // AppKit's rows are 22 points apart: a 20-point row (the box with two points above
            // and below) and two between.
            ui.spacing_mut().item_spacing.y = 2.0;
            let row_width = ui.available_width();
            let line = egui::Layout::left_to_right(egui::Align::Center);
            ui.add_space(6.0);
            let mut at = 0;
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
                let here = at;
                at += 1;
                let backing = ui.painter().add(egui::Shape::Noop);
                let row = ui.allocate_ui_with_layout(egui::vec2(row_width, 20.0), line, |ui| {
                    ui.add_space(8.0 + 4.0);
                    category_tick(ui, tick, name, &look)
                });
                let mut flip = row.inner;
                paste_row(
                    ui,
                    backing,
                    egui::Rect::from_min_size(row.response.rect.min, egui::vec2(row_width, 20.0)),
                    here,
                    highlighted,
                    moved,
                    &look,
                );
                if flip {
                    *highlighted = here;
                }
                flip |= space_on == Some(here);
                if flip {
                    ticked.retain(|p| !props.contains(p));
                    if tick != Tick::On {
                        ticked.extend(props.iter().copied());
                    }
                }
                for prop in props {
                    let on = ticked.contains(prop);
                    let here = at;
                    at += 1;
                    let backing = ui.painter().add(egui::Shape::Noop);
                    let row = ui.allocate_ui_with_layout(egui::vec2(row_width, 20.0), line, |ui| {
                        ui.add_space(8.0 + 20.0 + 4.0);
                        let tick = if on { Tick::On } else { Tick::Off };
                        super::controls::check(
                            ui,
                            tick,
                            strings::paste_property(*prop),
                            Size::Regular,
                        )
                        .clicked()
                    });
                    paste_row(
                        ui,
                        backing,
                        egui::Rect::from_min_size(
                            row.response.rect.min,
                            egui::vec2(row_width, 20.0),
                        ),
                        here,
                        highlighted,
                        moved,
                        &look,
                    );
                    let clicked = row.inner;
                    if clicked {
                        *highlighted = here;
                    }
                    if clicked || space_on == Some(here) {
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
    quick_sets(ui, side, ticked, &visible, previous, default, &look);
    ui.add_space(14.0);
    let right = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(egui::vec2(width, button_height), right, |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let paste = ui
            .add_enabled_ui(true, |ui| {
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
    if enter {
        *reply = Some(Reply::Yes);
    }
}

/// The highlight behind a row the keys act on: the selection colour at a strength the box and its
/// title stay readable on, 8 points in from the list at each side; the list follows it when a key
/// moved it.
fn paste_row(
    ui: &mut Ui,
    backing: egui::layers::ShapeIdx,
    rect: egui::Rect,
    at: usize,
    highlighted: &usize,
    moved: bool,
    look: &Look,
) {
    if *highlighted != at {
        return;
    }
    let bar = egui::Rect::from_x_y_ranges(rect.left() + 8.0..=rect.right() - 8.0, rect.y_range());
    ui.painter().set(
        backing,
        egui::epaint::RectShape::filled(bar, 4.0, look.selection.gamma_multiply(0.45)),
    );
    if moved {
        ui.scroll_to_rect(bar.expand2(egui::vec2(0.0, 2.0)), None);
    }
}

/// The right column of the paste sheet: a hint, the quick sets with their keys, and at the foot
/// the pop-up of the set the sheet opens with (PastePropertiesSheet.buildPresets).
fn quick_sets(
    ui: &mut Ui,
    side: egui::Rect,
    ticked: &mut Vec<paste::Prop>,
    visible: &[paste::Prop],
    previous: &[paste::Prop],
    default: &mut paste::Preset,
    look: &Look,
) {
    let small = |ui: &Ui, text: &str, colour| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), egui::FontId::proportional(11.0), colour)
    };
    let inner = side.shrink2(egui::vec2(8.0, 6.0));
    let mut y = inner.top();
    for (text, after) in [(strings::PASTE_HINT, 6.0), (strings::PASTE_QUICK, 10.0)] {
        let galley = small(ui, text, look.label);
        let height = galley.size().y.ceil() + 1.0;
        let said = egui::Rect::from_min_size(egui::pos2(inner.left(), y), galley.size());
        ui.interact(
            said,
            ui.scope_id().with(("quick words", text)),
            egui::Sense::hover(),
        )
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
        ui.painter()
            .galley(egui::pos2(inner.left(), y), galley, look.label);
        y += height + after;
    }
    for preset in paste::Preset::ALL {
        let row =
            egui::Rect::from_min_size(egui::pos2(inner.left(), y), egui::vec2(inner.width(), 22.0));
        let response = ui.interact(
            row,
            ui.scope_id().with(("quick set", preset.key_name())),
            egui::Sense::click(),
        );
        let words = strings::paste_quick_set(preset);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &words));
        let key = small(ui, preset.key_name(), look.label);
        let centre = row.center().y;
        ui.painter().galley(
            egui::pos2(row.left() + 6.0, centre - key.size().y / 2.0),
            key,
            look.label,
        );
        let mut job = egui::text::LayoutJob::simple_singleline(
            words,
            egui::FontId::proportional(11.0),
            look.label,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(row.width() - 28.0 - 4.0);
        let title = ui.painter().layout_job(job);
        ui.painter().galley(
            egui::pos2(row.left() + 28.0, centre - title.size().y / 2.0),
            title,
            look.label,
        );
        if response.clicked() {
            *ticked = preset.toggled(ticked, visible, previous);
        }
        y += 22.0;
    }
    // The foot rides at the bottom of the column: its label, then the pop-up.
    let label = small(ui, strings::PASTE_OPEN_WITH, look.label);
    let pop_height = Size::Small.height();
    let foot = egui::Rect::from_min_size(
        egui::pos2(inner.left(), inner.bottom() - pop_height),
        egui::vec2(inner.width(), pop_height),
    );
    ui.painter().galley(
        egui::pos2(foot.left(), foot.center().y - label.size().y / 2.0),
        label.clone(),
        look.label,
    );
    let left = foot.left() + label.size().x + 6.0;
    let mut foot_ui = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(
        egui::pos2(left, foot.top()),
        foot.max,
    )));
    let chosen = strings::paste_default_name(*default);
    let width = foot.right() - left;
    let (_, picked) = super::controls::popup(
        &mut foot_ui,
        &chosen,
        Some(width),
        Size::Small,
        false,
        |ui| {
            let mut picked = None;
            for preset in paste::Preset::ALL {
                let on = preset == *default;
                let name = strings::paste_default_name(preset);
                if super::controls::menu_choice(ui, on, name).clicked() {
                    picked = Some(preset);
                    ui.close();
                }
            }
            picked
        },
    );
    if let Some(Some(preset)) = picked {
        *default = preset;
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

/// The first number, the step and what stands round the numbers, their names in one column beside
/// fields as wide as the macOS app's.
fn renumber(ui: &mut Ui, question: &mut Question) {
    let Question {
        text,
        second,
        prefix,
        suffix,
        new,
        ..
    } = question;
    for (name, text, new) in [
        (strings::RENUMBER_START, text, new),
        (strings::RENUMBER_STEP, second, &mut false),
        (strings::RENUMBER_PREFIX, prefix, &mut false),
        (strings::RENUMBER_SUFFIX, suffix, &mut false),
    ] {
        field(ui, name, Some(90.0), 150.0, text, new);
    }
}

/// A named field; a `new` one takes the keys, its text selected.
fn field(
    ui: &mut Ui,
    name: &str,
    column: Option<f32>,
    width: f32,
    text: &mut String,
    new: &mut bool,
) {
    ui.horizontal(|ui| {
        let said = ui.label(name);
        if let Some(column) = column {
            ui.add_space((column - said.rect.width()).max(0.0));
        }
        let response = ui.add(TextEdit::singleline(text).desired_width(width));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, name));
        if std::mem::take(new) {
            response.request_focus();
            super::cue_list::select_all(ui.ctx(), response.id);
        }
        super::cue_list::select_on_tab(&response);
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

/// The copied cue as the paste sheet's title names it: number and name, then cut in the middle to
/// 60 characters (WorkspaceWindowController.shortened).
fn paste_label(source: &Cue) -> String {
    let number = source.number.as_deref().filter(|n| !n.is_empty());
    let name = source.display_name();
    let whole = match number {
        Some(number) if name.is_empty() => number.to_owned(),
        Some(number) => format!("{number} \u{b7} {name}"),
        None if name.is_empty() => strings::kind(source.kind.type_name()).to_owned(),
        None => name.to_string(),
    };
    let chars: Vec<char> = whole.chars().collect();
    if chars.len() <= 60 {
        return whole;
    }
    let mut out: String = chars.iter().take(29).collect();
    out.push('\u{2026}');
    out.extend(chars.iter().skip(chars.len() - 30));
    out
}
