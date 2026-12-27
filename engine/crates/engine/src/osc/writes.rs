// SPDX-License-Identifier: GPL-3.0-or-later

//! What a write over OSC may change in a cue, and what counts as running, by the workspace alone: the OSC side's copy of it, or the
//! control loop's own.

use openlab_core::protocol::WireCueState;
use openlab_core::{
    Crosspoint, Cue, CueId, CueKind, CueLevels, CueListId, CueOutput, CueProperty, MAX_CHANNELS,
    MAX_CUE_OUTPUTS, NetworkFadeType, NetworkSend, PlayCount, SILENCE_DB, Workspace,
};
use uuid::Uuid;

use super::{CueField, Setting};

/// [`OscShow::new_target`](super::OscShow::new_target).
pub fn new_target(ws: &Workspace, id: CueId, field: CueField, text: &str) -> Option<Option<CueId>> {
    let cue = ws.find_cue(id).filter(|c| c.kind.has_target())?;
    let by_id = field == CueField::CueTargetId;
    if text.is_empty() || (by_id && text == "none") {
        return Some(None);
    }
    let target = if by_id {
        ws.target(CueId(Uuid::parse_str(text).ok()?))
    } else {
        ws.target_numbered(text)
    }?;
    (!openlab_core::target_refused(cue, target)).then_some(Some(target.id()))
}

/// [`OscShow::writable`](super::OscShow::writable).
pub fn writable(ws: &Workspace, id: CueId, field: CueField) -> bool {
    ws.find_cue(id).is_some_and(|cue| takes(ws, cue, field))
}

/// Whether a cue of `cue`'s kind has `field` to write.
pub fn takes(ws: &Workspace, cue: &Cue, field: CueField) -> bool {
    match field {
        CueField::Duration => {
            matches!(
                cue.kind,
                CueKind::Wait { .. }
                    | CueKind::Fade { .. }
                    | CueKind::Mic { .. }
                    | CueKind::Timecode { .. }
            ) || osc_message(ws, &cue.kind).is_some()
        }
        CueField::Opacity
        | CueField::Layer
        | CueField::PreserveAspectRatio
        | CueField::Translation
        | CueField::TranslationX
        | CueField::TranslationY
        | CueField::Scale
        | CueField::ScaleX
        | CueField::ScaleY => {
            matches!(cue.kind, CueKind::Video { .. } | CueKind::Text { .. })
        }
        CueField::Text => matches!(cue.kind, CueKind::Text { .. }),
        CueField::FileTarget | CueField::StartTime | CueField::EndTime => cue.kind.has_media(),
        CueField::PlayCount => own_loop(&cue.kind).is_some(),
        CueField::FillStage
        | CueField::FillStyle
        | CueField::Smooth
        | CueField::CropTop
        | CueField::CropBottom
        | CueField::CropLeft
        | CueField::CropRight => matches!(cue.kind, CueKind::Video { .. }),
        CueField::PathSmooth => {
            matches!(cue.kind, CueKind::Fade { .. }) || osc_message(ws, &cue.kind).is_some()
        }
        // A text or hex message goes out once: only an OSC one can fade, as in QLab.
        CueField::FadeType
        | CueField::FadeFrom
        | CueField::FadeTo
        | CueField::FadeNumberType
        | CueField::Fps => osc_message(ws, &cue.kind).is_some(),
        CueField::TargetMode | CueField::PatchTargetId => {
            matches!(cue.kind, CueKind::Fade { .. } | CueKind::Reset { .. })
        }
        CueField::Rate | CueField::PreservePitch => cue.kind.playback_rate().is_some(),
        _ => true,
    }
}

/// How often the cue plays as a whole; none for one without a file, or with slices, whose loops are theirs.
pub fn own_loop(kind: &CueKind) -> Option<PlayCount> {
    let (slices, count) = match kind {
        CueKind::Audio {
            slices,
            last_slice_play_count,
            ..
        } => (slices, *last_slice_play_count),
        CueKind::Video { timing, .. } => (&timing.slices, timing.last_slice_play_count),
        _ => return None,
    };
    slices.is_empty().then_some(count)
}

/// The level at `input` and `output`, 0 the main row or column; silence where nothing is routed. `None`: the
/// cue has no levels, or not that one.
pub fn level(ws: &Workspace, kind: &CueKind, (input, output): (u8, u8)) -> Option<f64> {
    let levels = kind.levels()?;
    Some(match (place(input), place(output)) {
        (None, None) => levels.master_db,
        (None, Some(output)) if output < outputs_of(ws, kind) => {
            levels.outputs.get(output).map_or(SILENCE_DB, |o| o.db)
        }
        (Some(input), None) if input < MAX_CHANNELS as usize => {
            levels.input_db.get(input).copied().unwrap_or(0.0)
        }
        (Some(input), Some(output))
            if input < MAX_CHANNELS as usize && output < outputs_of(ws, kind) =>
        {
            (levels.crosspoints.iter())
                .find(|c| (c.input as usize, c.output as usize) == (input, output))
                .map_or(SILENCE_DB, |c| c.db)
        }
        _ => return None,
    })
}

/// The levels as [`level`] numbers them: the main row and those of the first `inputs` inputs. One pass over the
/// crosspoints, of which a cue may have thousands.
pub fn rows(ws: &Workspace, kind: &CueKind, inputs: usize) -> Option<Vec<Vec<f64>>> {
    let levels = kind.levels()?;
    let mut rows = vec![vec![SILENCE_DB; outputs_of(ws, kind) + 1]; inputs + 1];
    let sent = (levels.input_db.iter().copied()).chain(std::iter::repeat(0.0));
    for (row, main) in rows
        .iter_mut()
        .zip(std::iter::once(levels.master_db).chain(sent))
    {
        if let Some(first) = row.first_mut() {
            *first = main;
        }
    }
    let main = rows.iter_mut().take(1).flatten().skip(1);
    for (at, output) in main.zip(&levels.outputs) {
        *at = output.db;
    }
    for c in &levels.crosspoints {
        let row = rows.get_mut(c.input as usize + 1);
        if let Some(at) = row.and_then(|row| row.get_mut(c.output as usize + 1)) {
            *at = c.db;
        }
    }
    Some(rows)
}

/// The row or column after the main one that `number` is.
fn place(number: u8) -> Option<usize> {
    usize::from(number).checked_sub(1)
}

/// How many outputs the levels of a cue have: its output patch's, and any it has a level for.
pub fn outputs_of(ws: &Workspace, kind: &CueKind) -> usize {
    let own = kind.levels().map_or(0, |levels| levels.outputs.len());
    let patch = kind.sound_patch();
    let patch = ws.patches.iter().find(|p| Some(p.id) == patch);
    patch
        .map_or(own, |p| own.max(p.outputs.len()))
        .min(MAX_CUE_OUTPUTS as usize)
}

/// [`OscShow::worked_out`](super::OscShow::worked_out).
pub fn worked_out(ws: &Workspace, id: CueId, field: CueField, to: Setting) -> Option<CueProperty> {
    let kind = &ws.find_cue(id)?.kind;
    let (key, value) = match (field, to) {
        (CueField::InfiniteLoop, Setting::On(on)) => {
            let count = match (own_loop(kind)?, on) {
                (_, true) => PlayCount::Endless,
                (PlayCount::Endless, false) => PlayCount::ONCE,
                (count, false) => count,
            };
            ("last_slice_play_count", serde_json::to_value(count).ok()?)
        }
        (CueField::Level(Some(place)), Setting::Db(db)) => (
            "levels",
            serde_json::to_value(with_level(ws, kind, place, db)?).ok()?,
        ),
        (CueField::SliderLevel(Some(output)), Setting::Db(db)) => {
            let levels = with_level(ws, kind, (0, output), db)?;
            ("levels", serde_json::to_value(levels).ok()?)
        }
        _ => return None,
    };
    let mut fields = serde_json::Map::new();
    fields.insert(key.to_owned(), value);
    Some(CueProperty::KindFields { value: fields })
}

/// The cue's levels with that one of them at `db`; a mute there stays. `None`: it has not that one.
fn with_level(ws: &Workspace, kind: &CueKind, at: (u8, u8), db: f64) -> Option<CueLevels> {
    level(ws, kind, at)?;
    let mut levels = kind.levels()?.clone();
    match (place(at.0), place(at.1)) {
        (None, None) => levels.master_db = db,
        (None, Some(output)) => {
            if levels.outputs.len() <= output {
                let silent = CueOutput {
                    db: SILENCE_DB,
                    mute: false,
                };
                levels.outputs.resize(output + 1, silent);
            }
            levels.outputs.get_mut(output)?.db = db;
        }
        (Some(input), None) => {
            if levels.input_db.len() <= input {
                levels.input_db.resize(input + 1, 0.0);
            }
            *levels.input_db.get_mut(input)? = db;
        }
        (Some(input), Some(output)) => {
            let (input, output) = (u32::try_from(input).ok()?, u32::try_from(output).ok()?);
            let routed = |c: &&mut Crosspoint| (c.input, c.output) == (input, output);
            match levels.crosspoints.iter_mut().find(routed) {
                Some(cross) => cross.db = db,
                None => levels.crosspoints.push(Crosspoint {
                    input,
                    output,
                    db,
                    mute: false,
                }),
            }
        }
    }
    Some(levels)
}

/// How a Network cue sends its message over time, if its patch sends OSC; `None` for one on a
/// text or hex patch, which has no duration and no fade, and for any other cue.
pub fn osc_message<'a>(ws: &Workspace, kind: &'a CueKind) -> Option<&'a NetworkSend> {
    match kind {
        CueKind::Network {
            destination, send, ..
        } if ws.network_message_type(*destination).is_osc() => Some(send),
        _ => None,
    }
}

/// [`OscShow::writes_take_effect`](super::OscShow::writes_take_effect).
pub fn writes_take_effect(ws: &Workspace, id: CueId, field: CueField) -> bool {
    let Some(CueKind::Network { send, .. }) = ws.find_cue(id).map(|c| &c.kind) else {
        return true;
    };
    match field {
        // The values of a 1D fade only; a 2D fade's belong to its path.
        CueField::FadeFrom | CueField::FadeTo => send.fade_type == NetworkFadeType::Fade1d,
        CueField::FadeNumberType => send.fade_type != NetworkFadeType::None,
        _ => true,
    }
}

/// Whether the switch `field` of `cue` is on; `None`: it has none.
pub fn switch(ws: &Workspace, cue: &Cue, field: CueField) -> Option<bool> {
    let geometry = || match &cue.kind {
        CueKind::Video { geometry, .. } | CueKind::Text { geometry, .. }
            if takes(ws, cue, field) =>
        {
            Some(geometry)
        }
        _ => None,
    };
    Some(match field {
        CueField::Armed => cue.armed,
        CueField::Flagged => cue.flagged,
        CueField::FillStage => geometry()?.fill_stage,
        CueField::Smooth => geometry()?.smooth,
        CueField::PreserveAspectRatio => geometry()?.scale_locked,
        CueField::PathSmooth => match &cue.kind {
            CueKind::Fade { path, .. } => path.smooth,
            kind => osc_message(ws, kind)?.path.smooth,
        },
        CueField::PreservePitch => match &cue.kind {
            CueKind::Audio { preserve_pitch, .. } => *preserve_pitch,
            CueKind::Video { timing, .. } => timing.preserve_pitch,
            _ => return None,
        },
        CueField::InfiniteLoop => own_loop(&cue.kind)? == PlayCount::Endless,
        _ => return None,
    })
}

/// [`OscShow::top_level_list`](super::OscShow::top_level_list).
pub fn top_level_list(ws: &Workspace, cue: CueId) -> Option<CueListId> {
    ws.cue_lists
        .iter()
        .find(|l| l.cues.iter().any(|c| c.id == cue))
        .map(|l| l.id)
}

/// Running: waiting, playing, fading or stopping (not paused, loaded or broken).
pub fn is_running(state: Option<WireCueState>) -> bool {
    matches!(
        state,
        Some(
            WireCueState::PreWaiting
                | WireCueState::Running
                | WireCueState::PostWaiting
                | WireCueState::Fading
                | WireCueState::Stopping
        )
    )
}
