// SPDX-License-Identifier: GPL-3.0-or-later

//! Audition, as the macOS app's page: where the cues that are auditioned play, a row each for
//! sound, pictures, MIDI, timecode and network, and one for what a cue aimed at a patch does. A
//! row's pop-up offers the cue's own output (the show's), none, and each patch, stage or
//! destination of the workspace; Edit beside it opens the chosen one's settings, and is off until
//! one is chosen. A button under the rows opens the windows auditioned pictures are shown in, which
//! the engine keeps. Show Mode locks none of it, as the other output pages.

use eframe::egui::{self, Role, Ui, WidgetInfo};
use openlab_core::protocol::Request;
use openlab_core::{
    AuditionOutput, AuditionPatchCues, AuditionRow, AuditionVideo, Command, PatchId, StageId,
    WorkspaceSetting,
};

use super::{Form, Page, set, tell};
use crate::strings;
use crate::strings::settings as words;
use crate::ui::controls::{self, Button, Size};
use crate::ui::window::View;

/// The page's measures, the Mac's: the gap between its parts, a grid's gaps, a pop-up's width.
const STACK_GAP: f32 = 12.0;
const GRID_GAP: f32 = 8.0;
const POPUP: f32 = 300.0;
const INTRO_FONT: f32 = 12.0;

/// What a row's Edit opens.
#[derive(Clone, Copy)]
enum Edit {
    Patch(PatchId),
    Stage(StageId),
    Page(Page),
}

/// One row: its name, what its pop-up offers (a heading stands over the workspace's own) and
/// what its Edit opens: `None` while nothing to edit is chosen, no button at all with `edits` off.
struct Line {
    name: &'static str,
    choices: Vec<(String, AuditionRow)>,
    heading: Option<(usize, &'static str)>,
    now: AuditionRow,
    edit: Option<Edit>,
    edits: bool,
}

/// A row for a kind of output that goes through patches of `patches`.
fn through<Id: Copy + PartialEq>(
    name: &'static str,
    own: &'static str,
    (heading, patches): (&'static str, Vec<(Id, String)>),
    now: AuditionOutput<Id>,
    row: impl Fn(AuditionOutput<Id>) -> AuditionRow,
    edit: impl Fn(Id) -> Edit,
) -> Line {
    let mut choices = vec![
        (own.to_owned(), row(AuditionOutput::Unchanged)),
        (words::AUDITION_NONE.to_owned(), row(AuditionOutput::None)),
    ];
    let heading = (!patches.is_empty()).then_some((choices.len(), heading));
    choices.extend(patches.into_iter().map(|(id, name)| {
        let name = if name.is_empty() {
            words::UNTITLED_PATCH.to_owned()
        } else {
            name
        };
        (name, row(AuditionOutput::Patch(id)))
    }));
    Line {
        name,
        choices,
        heading,
        now: row(now),
        edit: now.patch().map(edit),
        edits: true,
    }
}

fn lines(view: &View<'_>) -> Vec<Line> {
    let store = &view.doc.store;
    let ws = store.workspace();
    let chosen = ws.settings.audition;
    let patches = || {
        let all = ws.patches.iter().map(|p| (p.id, p.name.clone()));
        (words::AUDITION_PATCHES, all.collect::<Vec<_>>())
    };
    let midi = ws.midi_patches.iter().map(|p| (p.id, p.name.clone()));
    let network = ws.network_patches.iter().map(|p| (p.id, p.name.clone()));
    let video = |value| AuditionRow::Video { value };
    let mut stages = vec![
        (
            words::AUDITION_OWN_STAGE.to_owned(),
            video(AuditionVideo::Unchanged),
        ),
        (words::AUDITION_NONE.to_owned(), video(AuditionVideo::None)),
        (
            words::AUDITION_WINDOW.to_owned(),
            video(AuditionVideo::Window),
        ),
    ];
    let heading = (!ws.stages.is_empty()).then_some((stages.len(), words::AUDITION_STAGES));
    stages.extend(ws.stages.iter().map(|s| {
        (
            strings::stage_title(&s.name, &store.destinations(s)),
            video(AuditionVideo::Stage(s.id)),
        )
    }));
    let patch_cues = |value| AuditionRow::PatchCues { value };
    vec![
        through(
            words::AUDITION_AUDIO,
            words::AUDITION_OWN_PATCH,
            patches(),
            chosen.audio,
            |value| AuditionRow::Audio { value },
            Edit::Patch,
        ),
        Line {
            name: words::AUDITION_VIDEO,
            choices: stages,
            heading,
            now: video(chosen.video),
            edit: chosen.video.stage().map(Edit::Stage),
            edits: true,
        },
        through(
            words::AUDITION_MIDI,
            words::AUDITION_OWN_PATCH,
            (words::AUDITION_MIDI_PATCHES, midi.collect()),
            chosen.midi,
            |value| AuditionRow::Midi { value },
            |_| Edit::Page(Page::MidiOutputs),
        ),
        through(
            words::AUDITION_TIMECODE,
            words::AUDITION_OWN_PATCH,
            patches(),
            chosen.timecode,
            |value| AuditionRow::Timecode { value },
            Edit::Patch,
        ),
        through(
            words::AUDITION_NETWORK,
            words::AUDITION_OWN_DESTINATION,
            (words::AUDITION_DESTINATIONS, network.collect()),
            chosen.network,
            |value| AuditionRow::Network { value },
            |_| Edit::Page(Page::Network),
        ),
        Line {
            name: words::AUDITION_PATCH_CUES,
            choices: vec![
                (
                    words::AUDITION_PATCH_NOTHING.to_owned(),
                    patch_cues(AuditionPatchCues::None),
                ),
                (
                    words::AUDITION_PATCH_ACT.to_owned(),
                    patch_cues(AuditionPatchCues::Unchanged),
                ),
            ],
            heading: None,
            now: patch_cues(chosen.patch_cues),
            edit: None,
            edits: false,
        },
    ]
}

pub fn show(ui: &mut Ui, view: &mut View<'_>) {
    let look = view.look;
    let width = ui.available_width();
    let mut form = Form::new(ui);
    let intro = egui::FontId::proportional(INTRO_FONT);
    let h = form.words(ui, 0.0, width, words::AUDITION_INTRO, intro, look.label);
    form.y += h + STACK_GAP;

    let lines = lines(view);
    let font = controls::font(Size::Regular);
    let names = (lines.iter())
        .map(|l| controls::text_width(ui, l.name, Size::Regular).ceil())
        .fold(0.0, f32::max);
    let height = Size::Regular.height();
    let mut picked = None;
    let mut edit = None;
    for line in &lines {
        // The name's words end at the pop-ups, as a grid's trailing column.
        let wide = controls::text_width(ui, line.name, Size::Regular).ceil();
        let text = controls::label_line(&font);
        form.y += (height - text) / 2.0;
        let mut cell = form.cell(ui, names - wide, wide, text);
        controls::label(&mut cell, line.name, font.clone(), look.label, None);
        form.y -= (height - text) / 2.0;

        let x = names + GRID_GAP;
        let shown = (line.choices.iter().find(|(_, row)| *row == line.now))
            .map_or("", |(title, _)| title.as_str());
        let mut cell = form.cell(ui, x, POPUP, height);
        let (response, _) =
            controls::popup(&mut cell, shown, Some(POPUP), Size::Regular, false, |ui| {
                for (at, (title, row)) in line.choices.iter().enumerate() {
                    if let Some((first, heading)) = line.heading
                        && first == at
                    {
                        controls::menu_separator(ui);
                        ui.add_enabled(false, controls::menu_item(heading));
                    }
                    let on = *row == line.now;
                    if controls::menu_choice(ui, on, title.as_str()).clicked() && !on {
                        picked = Some(*row);
                    }
                }
            });
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::ComboBox, true, line.name);
            info.current_text_value = Some(shown.to_owned());
            info
        });
        if line.edits {
            let button = Button::new(words::AUDITION_EDIT);
            let size = button.fitting(ui);
            let mut cell = form.cell(ui, x + POPUP + GRID_GAP, size.x, height);
            let on = line.edit.is_some();
            let pressed = (cell.add_enabled_ui(on, |ui| button.show(ui))).inner;
            pressed.widget_info(|| {
                WidgetInfo::labeled(Role::Button, on, words::audition_edit(line.name))
            });
            let stage = matches!(line.now, AuditionRow::Video { .. });
            let tip = words::audition_edit_tip(stage, on);
            if (pressed.on_hover_text(tip).on_disabled_hover_text(tip)).clicked() {
                edit = line.edit;
            }
        }
        form.y += height + GRID_GAP;
    }
    form.y += STACK_GAP - GRID_GAP;
    let button = Button::new(words::AUDITION_WINDOWS);
    let size = button.fitting(ui);
    let on = view.doc.store.video != Some(false);
    let mut cell = form.cell(ui, 0.0, size.x, height);
    let windows = (cell.add_enabled_ui(on, |ui| button.show(ui)).inner)
        .on_hover_text(words::AUDITION_WINDOWS_TIP)
        .clicked();
    form.y += height + STACK_GAP;
    form.note(ui, words::AUDITION_NOTE, width, 0.0);
    form.right = width;
    form.end(ui);

    if windows {
        tell(
            view,
            Request::SetAuditionWindows {
                open: true,
                every: false,
            },
        );
    }
    if let Some(row) = picked {
        let setting = WorkspaceSetting::Audition { row };
        set(view, Command::SetWorkspaceSetting { setting });
    }
    match edit {
        Some(Edit::Patch(id)) => view.win.settings.open_patch(id),
        Some(Edit::Stage(id)) => view.win.settings.open_stage(id),
        Some(Edit::Page(page)) => view.win.settings_page = page,
        None => {}
    }
}
