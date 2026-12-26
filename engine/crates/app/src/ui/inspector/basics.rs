// SPDX-License-Identifier: GPL-3.0-or-later

//! Basics: what every cue has.

use eframe::egui::{self, Align, Layout, Sense, Stroke, TextEdit, Ui, vec2};
use openlab_core::protocol::WireProblem;
use openlab_core::video_probe::ProbeReport;
use openlab_core::{
    Command, ContinueMode, Cue, CueColor, CueId, CueKind, CueProperty, PatchId, TargetType, TextRun,
};

use super::{Chosen, Entry, caption, change, entry, label, label_sized, pick, set, tick};
use crate::client::Doc;
use crate::cues::{self, Field};
use crate::store::Store;
use crate::ui::controls::{self as ctl, Size};
use crate::ui::cue_list::kind_icon;
use crate::ui::icons;
use crate::ui::theme;
use crate::ui::window::{Do, View};
use crate::{strings, times};

/// The left column's width, its labels' and a time field's, as the macOS app's.
const LEFT: f32 = 182.0;
const LEFT_LABEL: f32 = 52.0;
/// The right column (the colours and the boxes).
const RIGHT: f32 = 103.0;
const GAP: f32 = 8.0;

pub fn show(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    // The middle and right columns take the tab's height: the notes fill it, the boxes at the
    // right sit at its foot.
    let height = ui.available_height().max(MIN_HEIGHT);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        ui.allocate_ui_with_layout(vec2(LEFT, height), Layout::top_down(Align::Min), |ui| {
            ui.add_enabled_ui(!view.doc.edit_locked(), |ui| left(ui, view, chosen));
        });
        let middle = (ui.available_width() - RIGHT - GAP).max(160.0);
        ui.allocate_ui_with_layout(vec2(middle, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(middle);
            centre(ui, view, chosen, height);
        });
        ui.allocate_ui_with_layout(vec2(RIGHT, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(RIGHT);
            right(ui, view, chosen, height);
        });
    });
}

/// The least the tab lays itself out in; shorter, it scrolls.
const MIN_HEIGHT: f32 = 148.0;

fn field(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, field: Field) {
    let store = &view.doc.store;
    let on = field.is_typed_for(store, chosen.all());
    // Off for several cues, the field is empty rather than mixed, as the macOS app's.
    let blank = !on && chosen.many();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        label(ui, LEFT_LABEL, strings::field(field));
        ui.add_enabled_ui(on, |ui| {
            let response = entry(
                ui,
                view,
                chosen,
                strings::field(field),
                |cue| {
                    if blank {
                        String::new()
                    } else {
                        shown(store, field, cue)
                    }
                },
                move |store, cue, text| field.command(store, cue, text),
                // An auto-following cue's post-wait keeps its box.
                Entry::short().blank(blank && field != Field::PostWait),
            );
            let asked = &mut view.win.inspector.focus_field;
            if asked.take_if(|f| *f == field).is_some() {
                response.request_focus();
                crate::ui::cue_list::select_all(ui.ctx(), response.id);
            }
        });
    });
}

/// A field's text in the Basics tab: a cue with no duration of its own reads zero there, as the
/// macOS app's field does, a still too; an Audio or a Video cue whose file is not read yet reads
/// nothing. A name is the one the cue goes by, though a Timecode cue's own label is only a hint.
fn shown(store: &Store, field: Field, cue: &Cue) -> String {
    let text = field.text(store, cue);
    match field {
        Field::Duration if text.is_empty() => {
            let read = match cue.kind {
                CueKind::Audio { .. } => false,
                CueKind::Video { .. } => matches!(
                    (store.durations.get(&cue.id)).and_then(|m| m.picture.as_ref()),
                    Some(ProbeReport::Still { .. })
                ),
                _ => true,
            };
            if read { times::precise(0.0) } else { text }
        }
        Field::Name if matches!(cue.kind, CueKind::Timecode { .. }) => cue.name.clone(),
        _ => text,
    }
}

fn left(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    for f in [
        Field::Number,
        Field::Duration,
        Field::PreWait,
        Field::PostWait,
    ] {
        field(ui, view, chosen, f);
    }
    // The pop-up is a small one, and its row as high.
    ui.spacing_mut().interact_size.y = Size::Small.height();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        label_sized(ui, LEFT_LABEL, strings::CONTINUE, Size::Small.height());
        let modes = [
            ContinueMode::DoNotContinue,
            ContinueMode::AutoContinue,
            ContinueMode::AutoFollow,
        ]
        .map(|m| (m, strings::continue_mode(m).to_owned()));
        let now = chosen.same(|c| c.continue_mode);
        // A cart's cue never continues (CL-04): its mode reads "do not continue" and is off.
        let in_cart = chosen.iter().any(|c| c.cart_position.is_some());
        ui.add_enabled_ui(!in_cart, |ui| {
            if let Some(value) = pick(ui, strings::CONTINUE, 124.0, now.as_ref(), &modes) {
                set(view, chosen, |_| CueProperty::ContinueMode { value });
            }
        });
    });
}

fn centre(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, height: f32) {
    let cue = chosen.first();
    let store = &view.doc.store;
    let top = ui.cursor().top();
    let width = ui.available_width();
    ui.spacing_mut().item_spacing.y = 2.0;
    let edits = !view.doc.edit_locked();
    caption(ui, strings::NAME);
    ui.horizontal(|ui| {
        if !edits {
            ui.disable();
        }
        ui.spacing_mut().item_spacing.x = 4.0;
        let (rect, space) =
            ui.allocate_exact_size(vec2(20.0, Size::Regular.field_height()), Sense::hover());
        // The row's own picture: a group's says its mode.
        if chosen.same(|c| c.kind.type_name()).is_some() {
            let icon = egui::Rect::from_center_size(rect.center(), vec2(16.0, 16.0));
            icons::draw(ui.painter(), icon, kind_icon(cue), view.look.dim);
            let name = strings::cue_type(&cue.kind);
            space.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &name));
        }
        let hint = if chosen.many() {
            String::new()
        } else {
            cues::label(store, cue).into_owned()
        };
        entry(
            ui,
            view,
            chosen,
            strings::NAME,
            |cue| shown(store, Field::Name, cue),
            |store, cue, text| Field::Name.command(store, cue, text),
            Entry::new(ui.available_width()).hint(&hint),
        );
    });
    ui.add_space(6.0);
    caption(ui, strings::TARGET);
    let aimed = chosen.iter().all(|c| c.kind.has_target());
    let filed = chosen.iter().all(|c| c.kind.has_media());
    ui.horizontal(|ui| {
        // A target or a file can still be shown: their rows lock their own parts.
        if !edits && !aimed && !filed {
            ui.disable();
        }
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.set_min_height(Size::Regular.field_height());
        if filed {
            file(ui, view, chosen);
        } else if aimed {
            target(ui, view, chosen);
        } else if chosen.many() {
            several_box(ui, 90.0, "", false, &view.look);
        } else {
            let look = view.look;
            let galley = ctl::truncated(
                ui,
                strings::TAKES_NO_TARGET,
                Size::Regular,
                ui.available_width(),
                look.label_dim,
            );
            let (rect, _) = ui.allocate_exact_size(
                vec2(galley.size().x, Size::Regular.field_height()),
                Sense::hover(),
            );
            ui.painter().galley(
                egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
                galley,
                look.label_dim,
            );
        }
    });
    ui.add_space(6.0);
    caption(ui, strings::NOTES);
    let used = ui.cursor().top() - top;
    let room = (height - used - GAP).max(48.0);
    let writes = !view.doc.notes_locked();
    let response = ui.add_enabled_ui(writes, |ui| {
        entry(
            ui,
            view,
            chosen,
            strings::NOTES,
            |cue| cue.notes.clone(),
            notes_command,
            Entry::new(width).tall(room),
        )
    });
    let response = response.inner;
    if std::mem::take(&mut view.win.inspector.focus_notes) {
        response.request_focus();
    }
}

fn problems(
    problems: &[openlab_core::protocol::WireProblem],
    store: &Store,
    kind: &str,
) -> Vec<String> {
    let label = crate::ui::warnings::labeler(store);
    problems
        .iter()
        .map(|p| strings::problem(p, kind, &label))
        .collect()
}

/// The chosen cues' notes in a field of the size given; the window's top has one too.
pub fn notes(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    width: f32,
    height: f32,
    field: &str,
) -> egui::Response {
    let shown = egui::ScrollArea::vertical()
        .id_salt(("notes", ui.scope_id()))
        .max_height(height)
        .show(ui, |ui| {
            super::typed_in(
                ui,
                view,
                chosen,
                field,
                |cue| cue.notes.clone(),
                notes_command,
                |ui, text, id, _| {
                    let edit = TextEdit::multiline(text)
                        .id(id)
                        .hint_text(strings::NOTES)
                        .desired_width(width)
                        .min_size(vec2(width, height))
                        .desired_rows(1);
                    super::notes_keys(ui, id, edit, |ui, edit| ui.add(edit))
                },
            )
        });
    crate::ui::typing::own_scroll(ui, shown.inner.id, shown.inner_rect);
    shown.inner
}

pub fn notes_command(_: &Store, cue: &Cue, text: &str) -> Result<Option<Command>, &'static str> {
    Ok((text != cue.notes).then(|| {
        cues::set(
            cue.id,
            CueProperty::Notes {
                value: text.to_owned(),
                runs: restyle(&cue.notes_runs, &cue.notes, text),
            },
        )
    }))
}

/// The styled parts of a text after an edit: this app shows notes plain, and typing in them keeps
/// the styles another app gave the parts not typed over.
pub fn restyle(runs: &[TextRun], old: &str, new: &str) -> Vec<TextRun> {
    let (old, new): (Vec<u16>, Vec<u16>) =
        (old.encode_utf16().collect(), new.encode_utf16().collect());
    let same =
        |pairs: &mut dyn Iterator<Item = (&u16, &u16)>| pairs.take_while(|(a, b)| a == b).count();
    let head = same(&mut old.iter().zip(&new));
    let tail = same(&mut old.iter().rev().zip(new.iter().rev()))
        .min(old.len() - head)
        .min(new.len() - head);
    // A place in the old text, in the new one. What is put in just before a styled part is not in
    // it: its start goes with what follows, its end stays with what is before.
    let kept = |at: usize| (at <= head).then_some(at);
    let pushed =
        |at: usize| (at >= old.len() - tail).then(|| new.len() - (old.len() - at.min(old.len())));
    runs.iter()
        .filter_map(|run| {
            let from = usize::try_from(run.start).ok()?;
            let to = from.checked_add(usize::try_from(run.length).ok()?)?;
            let from = pushed(from).or_else(|| kept(from)).unwrap_or(head);
            let to = kept(to).or_else(|| pushed(to)).unwrap_or(head);
            (to > from).then_some(())?;
            Some(TextRun {
                start: u32::try_from(from).ok()?,
                length: u32::try_from(to - from).ok()?,
                ..run.clone()
            })
        })
        .collect()
}

/// A file's whole path, from the show's folder for one stored beside it.
pub fn whole_path(store: &Store, media: &str) -> String {
    let dir = store
        .document
        .path
        .as_deref()
        .map(|p| p.replace('\\', "/"))
        .and_then(|p| p.rsplit_once('/').map(|(dir, _)| dir.to_owned()))
        .unwrap_or_default();
    openlab_core::resolve(&media.replace('\\', "/"), &dir)
}

/// The file of a cue on this computer, and whether another app may open it.
pub struct CueFile {
    pub path: String,
    pub opens: bool,
}

/// The cue's file; none for a cue without one, nor in another computer's show, whose files are
/// not here.
pub fn cue_file(doc: &Doc, cue: CueId) -> Option<CueFile> {
    let store = &doc.store;
    let media = store.cue(cue)?.kind.media()?.as_str();
    if media.is_empty() || doc.is_remote() {
        return None;
    }
    // Only a file the engine can play is handed to another app: a show file can name anything,
    // a program included.
    let refused = |p: &WireProblem| matches!(p, WireProblem::MediaUnsupported { .. });
    Some(CueFile {
        path: whole_path(store, media),
        opens: !is_missing(store, cue) && !store.problems(cue).iter().any(refused),
    })
}

pub fn is_missing(store: &Store, cue: CueId) -> bool {
    let missing = |p: &WireProblem| matches!(p, WireProblem::MediaMissing { .. });
    store.problems(cue).iter().any(missing)
}

/// A file as a cue's row names it: its whole path, or, of another computer's show, what that one
/// says of it.
fn shown_path(store: &Store, media: &str) -> String {
    match store.host {
        Some(_) => crate::collab::file_name(media).to_owned(),
        None => whole_path(store, media),
    }
}

/// A path as the path control's items: its folders, then the file.
pub fn path_items(path: &str) -> Vec<ctl::PathItem> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(i, part)| ctl::PathItem {
            icon: if i == last {
                ctl::PathIcon::File
            } else if i == 0 && part.ends_with(':') {
                ctl::PathIcon::Drive
            } else {
                ctl::PathIcon::Folder
            },
            title: ctl::path_title(part),
        })
        .collect()
}

/// The file problem a cue's file has, in the few words said beside it.
/// Another computer's is chosen again there only.
fn file_note(store: &Store, cue: &Cue) -> Option<(&'static str, String)> {
    let remote = store.host.is_some();
    store.problems(cue.id).iter().find_map(|p| {
        let words = match p {
            WireProblem::MediaMissing { .. } if remote => strings::collab::FILE_MISSING,
            WireProblem::MediaUnsupported { .. } if remote => strings::collab::FILE_UNSUPPORTED,
            WireProblem::MediaMissing { .. } => strings::FILE_MISSING,
            WireProblem::MediaUnsupported { .. } => strings::FILE_UNSUPPORTED,
            _ => return None,
        };
        if remote {
            return Some((words, words.to_owned()));
        }
        Some((
            words,
            problems(std::slice::from_ref(p), store, cue.kind.type_name()).join(" "),
        ))
    })
}

/// Shows the file selected in this computer's file browser, or its folder when the file is gone.
pub fn reveal_file(path: String) {
    with_file(path, "showing it in the file browser", show_file);
}

/// [`reveal_file`] on the caller's own thread.
pub fn show_file(file: &std::path::Path) -> std::io::Result<()> {
    if file.is_file() {
        crate::ui::settings::reveal(file, false)
    } else if let Some(folder) = file.parent().filter(|f| f.is_dir()) {
        crate::ui::settings::reveal(folder, true)
    } else {
        Ok(())
    }
}

/// Opens the file in the app this computer has for it.
pub fn open_file(path: String) {
    with_file(path, "opening it", crate::ui::settings::open_in_its_app);
}

/// Does something with a file on a thread of its own: a stalled disk never holds the window.
fn with_file(
    path: String,
    what: &'static str,
    act: impl FnOnce(&std::path::Path) -> std::io::Result<()> + Send + 'static,
) {
    let spawned = std::thread::Builder::new()
        .name("cue file".to_owned())
        .spawn(move || {
            if let Err(error) = act(std::path::Path::new(&path)) {
                crate::applog::log(&format!("{path}: {what} failed: {error}"));
            }
        });
    if let Err(error) = spawned {
        crate::applog::log(&format!("a cue's file: {what} failed: {error}"));
    }
}

/// A little borderless glyph button of the Target row.
fn glyph(ui: &mut Ui, drawing: &'static str, name: &str) -> egui::Response {
    ctl::Button::icon(drawing, name)
        .bezel(ctl::Bezel::Borderless)
        .width(16.0)
        .height(Size::Small.height())
        .show(ui)
        .on_hover_text(name)
}

/// The chosen cues' file as the Target row shows it: its path with its folders, the note of a
/// file that cannot be used, clear, show the file, and Choose.
pub fn file(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    file_with(ui, view, chosen, true);
}

/// The I/O tab's file row: the path, its note and clear, without Choose (a double-click
/// chooses).
pub fn file_row(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    file_with(ui, view, chosen, false);
}

fn file_with(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, choose_button: bool) {
    let store = &view.doc.store;
    let look = view.look;
    let locked = view.doc.edit_locked();
    let path = chosen.same(|c| c.kind.media().map(|m| m.as_str().to_owned()));
    let mixed = path.is_none();
    let path = path.flatten().unwrap_or_default();
    let note = if chosen.many() {
        None
    } else {
        file_note(store, chosen.first())
    };
    // The buttons keep their room; the path takes the rest. Several cues' files show in the Basics
    // tab in one plain box, without the buttons, and in the I/O tab with the buttons off, as the
    // macOS app's.
    let several = chosen.many() && choose_button;
    let buttons = if several {
        0.0
    } else {
        2.0 * 16.0 + 4.0 + if choose_button { 4.0 + 60.0 } else { 0.0 }
    };
    let note_width = note.as_ref().map_or(0.0, |(words, _)| {
        ctl::text_width(ui, words, Size::Small).ceil() + 4.0 + 6.0
    });
    let width = (ui.available_width() - buttons - note_width - 6.0).max(40.0);
    if several {
        // The rest of the row, as the Mac's one field for them: what they share, or that they differ.
        let whole = match path.as_str() {
            "" => String::new(),
            path => shown_path(store, path),
        };
        let words = if mixed { strings::MIXED } else { &whole };
        several_box(ui, ui.available_width(), words, !mixed, &look);
    } else if mixed {
        let words = ctl::PathItem {
            icon: ctl::PathIcon::None,
            title: strings::MIXED.to_owned(),
        };
        ctl::path_control(ui, &[words], width, strings::TARGET);
    } else if path.is_empty() {
        // The I/O tab has no button to choose one with.
        let words = if choose_button {
            strings::NO_FILE_YET
        } else {
            strings::NO_FILE
        };
        let height = Size::Small.field_height();
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::TextInput, false, strings::TARGET);
            info.current_text_value = Some(words.to_owned());
            info
        });
        ctl::field_bezel(ui.painter(), rect, Size::Small, false, &look);
        let galley = ctl::truncated(ui, words, Size::Small, rect.width() - 12.0, look.faint);
        ui.painter().galley(
            egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0),
            galley,
            look.faint,
        );
        if response.double_clicked() && !chosen.many() && !locked {
            view.out.push(Do::ChooseFile(chosen.first().id));
        }
    } else {
        let whole = shown_path(store, &path);
        let response = ctl::path_control(ui, &path_items(&whole), width, strings::TARGET)
            .on_hover_text(&whole);
        if response.double_clicked() && !chosen.many() && !locked {
            view.out.push(Do::ChooseFile(chosen.first().id));
        }
    }
    if let Some((words, tip)) = note {
        let galley = ctl::truncated(ui, words, Size::Small, note_width, look.orange);
        let (rect, response) = ui.allocate_exact_size(
            vec2(galley.size().x + 4.0, Size::Small.height()),
            Sense::hover(),
        );
        ui.painter().galley(
            egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
            galley,
            look.orange,
        );
        response.on_hover_text(tip);
    }
    if several {
        return;
    }
    ui.spacing_mut().item_spacing.x = 4.0;
    let single = !path.is_empty() && !chosen.many();
    // Another computer's file is shown there, and chosen from its show's folder.
    let remote = view.doc.is_remote();
    let why_not = crate::ui::show_files::why_not(view.doc);
    // One from outside that folder is not let go of here: it could not be chosen again.
    let outside = remote && crate::collab::is_outside(&path);
    let clear = ui
        .add_enabled_ui(single && why_not.is_none() && !outside && !locked, |ui| {
            let button = glyph(ui, "field-clear", strings::CLEAR_TARGET);
            button.on_disabled_hover_text(match &why_not {
                Some(why) => why,
                None if outside => strings::collab::CLEAR_OUTSIDE,
                None => strings::CLEAR_TARGET,
            })
        })
        .inner;
    if clear.clicked() {
        set(view, chosen, |_| CueProperty::Media { value: None });
    }
    let reveal = ui
        .add_enabled_ui(single && !remote, |ui| {
            glyph(ui, "field-reveal", strings::REVEAL_FILE)
        })
        .inner;
    if reveal.clicked() {
        view.out.push(Do::RevealFile(whole_path(store, &path)));
    }
    if !choose_button {
        return;
    }
    let choose = ui
        .add_enabled_ui(!chosen.many() && why_not.is_none() && !locked, |ui| {
            ctl::Button::icon("field-choose", strings::CHOOSE)
                .width(60.0)
                .show(ui)
                .on_hover_text(strings::CHOOSE)
                .on_disabled_hover_text(why_not.as_deref().unwrap_or(strings::CHOOSE))
        })
        .inner;
    if choose.clicked() {
        view.out.push(Do::ChooseFile(chosen.first().id));
    }
}

/// The Target box of several cues where it takes no typing: `words` in it, as a value or a hint.
fn several_box(ui: &mut Ui, width: f32, words: &str, value: bool, look: &theme::Look) {
    let size = Size::Regular;
    let (rect, response) = ui.allocate_exact_size(vec2(width, size.field_height()), Sense::hover());
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::TextInput, false, strings::TARGET);
        info.current_text_value = Some(words.to_owned());
        info
    });
    let mut painter = ui.painter().clone();
    painter.set_opacity(if words.is_empty() { super::BLANK } else { 1.0 });
    ctl::field_bezel(&painter, rect, size, false, look);
    let colour = if value {
        look.text
    } else {
        ui.visuals().weak_text_color()
    };
    let galley = ctl::truncated(ui, words, size, rect.width() - 12.0, colour);
    let at = egui::pos2(rect.left() + 6.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, colour);
}

/// What a Fade or Reset cue acts on: a cue, or a patch of the workspace.
fn target_type(kind: &CueKind) -> Option<TargetType> {
    matches!(kind, CueKind::Fade { .. } | CueKind::Reset { .. }).then(|| kind.target_type())
}

fn target_patch(kind: &mut CueKind) -> Option<(&mut TargetType, &mut Option<PatchId>)> {
    match kind {
        CueKind::Fade {
            target_type,
            target_patch,
            ..
        }
        | CueKind::Reset {
            target_type,
            target_patch,
            ..
        } => Some((target_type, target_patch)),
        _ => None,
    }
}

fn target(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>) {
    let store = &view.doc.store;
    let look = view.look;
    let edits = !view.doc.edit_locked();
    let now = chosen.same(|c| target_type(&c.kind));
    if chosen.iter().all(|c| target_type(&c.kind).is_some()) {
        let types = [
            (TargetType::Cue, strings::TARGET_CUE.to_owned()),
            (TargetType::Patch, strings::TARGET_PATCH_KIND.to_owned()),
        ];
        let now = now.flatten();
        let width = types
            .iter()
            .map(|(_, t)| ctl::text_width(ui, t, Size::Small).ceil())
            .fold(0.0, f32::max)
            + 40.0;
        let picked = ui.add_enabled_ui(edits, |ui| {
            pick(ui, strings::TARGET_TYPE, width, now.as_ref(), &types)
        });
        if let Some(to) = picked.inner {
            let first = store.workspace().patches.first().map(|p| p.id);
            change(view, chosen, None, |kind| {
                if let Some((target_type, patch)) = target_patch(kind) {
                    *target_type = to;
                    if to == TargetType::Patch {
                        *patch = patch.or(first);
                    }
                }
            });
        }
        if now == Some(TargetType::Patch) {
            let now = chosen.same(|c| c.kind.target_patch());
            let items: Vec<_> = store
                .workspace()
                .patches
                .iter()
                .map(|p| (Some(p.id), p.name.clone()))
                .collect();
            let gone = now
                .flatten()
                .is_some_and(|id| !store.workspace().patches.iter().any(|p| p.id == id));
            let width = items
                .iter()
                .map(|(_, t)| ctl::text_width(ui, t, Size::Small).ceil() + 40.0)
                .fold(90.0, f32::max)
                .min(220.0);
            let picked = ui.add_enabled_ui(edits, |ui| {
                pick(ui, strings::TARGET_PATCH, width, now.as_ref(), &items)
            });
            if let Some(to) = picked.inner {
                change(view, chosen, None, |kind| {
                    if let Some((_, patch)) = target_patch(kind) {
                        *patch = to;
                    }
                });
            }
            if gone {
                note(ui, strings::PATCH_MISSING, look.orange);
            }
            return;
        }
    }
    if chosen.iter().any(|c| !c.kind.target_type().is_cue()) {
        return;
    }
    ui.add_enabled_ui(edits, |ui| {
        entry(
            ui,
            view,
            chosen,
            strings::TARGET,
            |cue| Field::Target.text(store, cue),
            |store, cue, text| Field::Target.command(store, cue, text),
            Entry::new(90.0),
        );
    });
    // The name beside it and its buttons are one cue's.
    if chosen.many() {
        return;
    }
    let target = chosen.same(|c| c.kind.cue_target());
    let shown = match target {
        None => strings::MIXED.to_owned(),
        Some(None) => strings::TARGET_NONE.to_owned(),
        Some(Some(id)) => store.target(id).map_or_else(
            || strings::TARGET_GONE.to_owned(),
            |t| cues::target_label(store, t).into_owned(),
        ),
    };
    let room = (ui.available_width() - 16.0 - 4.0 - 16.0 - 6.0).max(0.0);
    note_in(ui, &shown, look.label_dim, room);
    // The note takes the row's room, so clear and show sit at its right end.
    let glyphs = 16.0 + 4.0 + 16.0 + ui.spacing().item_spacing.x;
    ui.add_space((ui.available_width() - glyphs).max(0.0));
    ui.spacing_mut().item_spacing.x = 4.0;
    let set_one = target.is_some_and(|t| t.is_some());
    let clear = ui
        .add_enabled_ui(set_one && edits, |ui| {
            glyph(ui, "field-clear", strings::CLEAR_TARGET)
        })
        .inner;
    if clear.clicked() {
        set(view, chosen, |_| CueProperty::Target { value: None });
    }
    let found = target.flatten().filter(|id| store.target(*id).is_some());
    let jump = ui
        .add_enabled_ui(found.is_some(), |ui| {
            glyph(ui, "field-jump", strings::SHOW_TARGET)
        })
        .inner;
    if jump.clicked()
        && let Some(id) = found
    {
        view.out.push(Do::ShowTarget(id));
    }
}

/// A note of the Target row in the regular font, as wide as its words.
fn note(ui: &mut Ui, words: &str, colour: egui::Color32) {
    let room = ui.available_width();
    note_in(ui, words, colour, room);
}

/// A note at most `room` wide, cut at its tail.
fn note_in(ui: &mut Ui, words: &str, colour: egui::Color32, room: f32) {
    let galley = ctl::truncated(ui, words, Size::Regular, room - 4.0, colour);
    let (rect, response) = ui.allocate_exact_size(
        vec2(
            (galley.size().x + 4.0).min(room),
            Size::Regular.field_height(),
        ),
        Sense::hover(),
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 2.0, rect.center().y - galley.size().y / 2.0),
        galley,
        colour,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, words));
}

fn right(ui: &mut Ui, view: &mut View<'_>, chosen: Chosen<'_>, height: f32) {
    let top = ui.cursor().top();
    ui.spacing_mut().item_spacing.y = 2.0;
    // Of what is here only the flag is for those who may only watch another computer's show.
    let edits = !view.doc.edit_locked();
    caption(ui, strings::INSPECTOR_COLOUR);
    ui.horizontal(|ui| {
        if !edits {
            ui.disable();
        }
        ui.spacing_mut().item_spacing.x = 3.0;
        colour(
            ui,
            view,
            chosen,
            chosen.same(|c| c.color),
            strings::COLOUR,
            |value| CueProperty::Color { value },
        );
        // The second colour is behind a lock: open, it can be chosen; closing it clears it.
        let second = chosen.same(|c| c.second_color);
        let unlocked =
            view.win.inspector.second_unlocked || second.is_none_or(|c| c != CueColor::None);
        let drawing = if unlocked {
            "colour-unlocked"
        } else {
            "colour-locked"
        };
        let lock = ctl::Button::icon(drawing, strings::SECOND_COLOUR)
            .bezel(ctl::Bezel::Borderless)
            .width(16.0)
            .height(Size::Small.height())
            .show(ui)
            .on_hover_text(strings::SECOND_COLOUR);
        if lock.clicked() {
            if unlocked {
                view.win.inspector.second_unlocked = false;
                set(view, chosen, |_| CueProperty::SecondColor {
                    value: CueColor::None,
                });
            } else {
                view.win.inspector.second_unlocked = true;
            }
        }
        ui.add_enabled_ui(unlocked, |ui| {
            colour(ui, view, chosen, second, strings::SECOND_COLOUR, |value| {
                CueProperty::SecondColor { value }
            });
        });
    });
    ui.add_space(4.0);
    let notes = !view.doc.notes_locked();
    let mut check =
        |ui: &mut Ui, name: &str, read: fn(&Cue) -> bool, property: fn(bool) -> CueProperty| {
            let on = if name == strings::FLAGGED {
                notes
            } else {
                edits
            };
            let ticked = ui.add_enabled_ui(on, |ui| tick(ui, chosen, name, read));
            if let Some(on) = ticked.inner {
                set(view, chosen, |_| property(on));
            }
        };
    check(
        ui,
        strings::FLAGGED,
        |c| c.flagged,
        |value| CueProperty::Flagged { value },
    );
    // The other boxes at the column's foot, the room above them empty.
    let foot = 3.0 * Size::Small.line().max(14.0) + 2.0 * 4.0;
    let used = ui.cursor().top() - top;
    ui.add_space((height - GAP - used - foot).max(GAP));
    ui.spacing_mut().item_spacing.y = 4.0;
    check(
        ui,
        strings::AUTO_LOAD,
        |c| c.auto_load,
        |value| CueProperty::AutoLoad { value },
    );
    check(
        ui,
        strings::ARMED,
        |c| c.armed,
        |value| CueProperty::Armed { value },
    );
    check(
        ui,
        strings::SKIP_DISARMED,
        |c| c.skip_if_disarmed,
        |value| CueProperty::SkipIfDisarmed { value },
    );
}

/// A colour pop-up as the macOS app's: small, 40 points wide, its swatch for a title; its menu
/// lists no colour, then each colour's swatch with its name.
pub(super) fn colour(
    ui: &mut Ui,
    view: &mut View<'_>,
    chosen: Chosen<'_>,
    now: Option<CueColor>,
    name: &str,
    property: fn(CueColor) -> CueProperty,
) {
    let mut picked = None;
    let (response, _) = ctl::popup(ui, "", Some(40.0), Size::Small, false, |ui| {
        ui.set_min_width(140.0);
        for c in CueColor::ALL {
            let text = strings::colour(c);
            let (rect, response) = ui.allocate_exact_size(vec2(140.0, 20.0), Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, 3.0, view.look.accent);
            }
            if Some(c) == now {
                ui.painter().text(
                    egui::pos2(rect.left() + 8.0, rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    "\u{2713}",
                    ctl::font(Size::Regular),
                    view.look.text,
                );
            }
            let dot = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 24.0, rect.center().y),
                vec2(12.0, 12.0),
            );
            swatch(ui, dot, c, &view.look);
            ui.painter().text(
                egui::pos2(rect.left() + 36.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                text,
                ctl::font(Size::Regular),
                view.look.text,
            );
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
            if response.clicked() {
                picked = Some(c);
                ui.close();
            }
        }
    });
    let said = format!("{name}: {}", now.map_or(strings::MIXED, strings::colour));
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ComboBox, enabled, name);
        info.current_text_value = Some(said.clone());
        info
    });
    let dot = egui::Rect::from_center_size(
        egui::pos2(response.rect.left() + 10.0 + 6.0, response.rect.center().y),
        vec2(12.0, 12.0),
    );
    // Colours that differ show none, as the macOS app's.
    if let Some(now) = now {
        swatch(ui, dot, now, &view.look);
    }
    response.on_hover_text(said);
    if let Some(c) = picked
        && Some(c) != now
    {
        set(view, chosen, |_| property(c));
    }
}

/// A colour's swatch: a circle with a thin secondary edge, filled with the colour if any.
fn swatch(ui: &Ui, rect: egui::Rect, colour: CueColor, look: &theme::Look) {
    let r = rect.width() / 2.0 - 0.75;
    if let Some(fill) = theme::cue_colour(colour, look) {
        ui.painter().circle_filled(rect.center(), r, fill);
    }
    ui.painter()
        .circle_stroke(rect.center(), r, Stroke::new(1.0, look.dim));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_in_styled_notes_keeps_the_styles_around_it() {
        let run = |start, length| TextRun {
            start,
            length,
            bold: true,
            ..TextRun::default()
        };
        // "one TWO three", TWO bold; a word put in before it, one after it, and inside it.
        let runs = [run(4, 3)];
        assert_eq!(
            restyle(&runs, "one TWO three", "one and TWO three"),
            [run(8, 3)]
        );
        assert_eq!(
            restyle(&runs, "one TWO three", "one TWO three four"),
            [run(4, 3)]
        );
        assert_eq!(
            restyle(&runs, "one TWO three", "one TWxO three"),
            [run(4, 4)]
        );
        assert_eq!(restyle(&runs, "one TWO three", "one three"), []);
        assert_eq!(restyle(&runs, "one TWO three", ""), []);
    }
}
