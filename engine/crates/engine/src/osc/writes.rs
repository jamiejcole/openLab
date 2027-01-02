// SPDX-License-Identifier: GPL-3.0-or-later

//! What a write over OSC may change in a cue, and what counts as running, by the workspace alone: the OSC side's copy of it, or the
//! control loop's own.

use openlab_core::protocol::WireCueState;
use openlab_core::{
    ContinueMode, Crosspoint, Cue, CueId, CueKind, CueLevels, CueListId, CueOutput, CueProperty,
    FillStyle, GroupMode, LevelLimits, LevelParam, MAX_CHANNELS, MAX_CUE_OUTPUTS,
    MAX_PLAYBACK_RATE, MIN_PLAYBACK_RATE, NetworkFadeType, NetworkNumberType, NetworkSend,
    PictureParam, PlayCount, PlaylistCrossfade, SILENCE_DB, TargetType, Workspace,
};
use serde_json::{Value, json};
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

/// [`OscShow::playlist_child`](super::OscShow::playlist_child).
pub fn playlist_child(ws: &Workspace, group: CueId, field: CueField, text: &str) -> Option<CueId> {
    let cue = ws.find_cue(group)?;
    playlist_switches(&cue.kind)?;
    let mut children = cue.children().iter();
    let child = if field == CueField::PlaylistCurrentCueId {
        let id = CueId(super::dispatch::cue_uuid(text)?);
        children.find(|c| c.id == id)
    } else {
        children.find(|c| c.number.as_deref() == Some(text))
    };
    child.map(|c| c.id)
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
        CueField::PlaylistCrossfade
        | CueField::PlaylistCrossfadeDuration
        | CueField::PlaylistCurrentCue
        | CueField::PlaylistCurrentCueId => playlist_crossfade(&cue.kind).is_some(),
        CueField::PlaylistLoop | CueField::PlaylistShuffle => {
            playlist_switches(&cue.kind).is_some()
        }
        _ => true,
    }
}

/// The crossfade of a playlist group; `None` for any other cue.
fn playlist_crossfade(kind: &CueKind) -> Option<&PlaylistCrossfade> {
    match kind {
        CueKind::Group {
            mode: GroupMode::Playlist { .. },
            crossfade,
            ..
        } => Some(crossfade),
        _ => None,
    }
}

/// The loop and shuffle switches of a playlist group; `None` for any other cue.
fn playlist_switches(kind: &CueKind) -> Option<(bool, bool)> {
    match kind {
        CueKind::Group {
            mode: GroupMode::Playlist { loop_, shuffle },
            ..
        } => Some((*loop_, *shuffle)),
        _ => None,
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

/// How many rows after the main one the levels of `cue` have; `file`: the channels of its file, where they are
/// known.
pub fn inputs_of(cue: &Cue, file: Option<u16>) -> Option<usize> {
    let levels = cue.kind.levels()?;
    let mic = match &cue.kind {
        CueKind::Mic { channels, .. } => u32::from(*channels),
        _ => 0,
    };
    let routed = levels.crosspoints.iter().map(|c| c.input + 1).max();
    let rows = (levels.input_db.len() as u32)
        .max(file.map_or(0, u32::from))
        .max(routed.unwrap_or(0))
        .max(mic)
        .min(MAX_CHANNELS);
    Some(rows as usize)
}

/// The level at `input` and `output` as the cue engine calls it.
pub fn level_param((input, output): (u8, u8)) -> LevelParam {
    let own = |number: u8| u32::from(number).checked_sub(1);
    match (own(input), own(output)) {
        (None, None) => LevelParam::Master,
        (None, Some(output)) => LevelParam::Output(output),
        (Some(input), None) => LevelParam::Input(input),
        (Some(input), Some(output)) => LevelParam::Crosspoint { input, output },
    }
}

/// What a live write of `field` sets, a value of the message for each. `None`: it only reads, or has none.
pub fn live_params(field: CueField) -> Option<Vec<LevelParam>> {
    use PictureParam as P;
    let pictures = |params: &[P]| params.iter().copied().map(LevelParam::Picture).collect();
    Some(match field {
        CueField::Level(Some(place)) => vec![level_param(place)],
        CueField::SliderLevel(Some(output)) => vec![level_param((0, output))],
        CueField::Rate => vec![LevelParam::Rate],
        CueField::Opacity => pictures(&[P::Opacity]),
        CueField::Translation => pictures(&[P::TranslationX, P::TranslationY]),
        CueField::TranslationX => pictures(&[P::TranslationX]),
        CueField::TranslationY => pictures(&[P::TranslationY]),
        CueField::Scale => pictures(&[P::ScaleX, P::ScaleY]),
        CueField::ScaleX => pictures(&[P::ScaleX]),
        CueField::ScaleY => pictures(&[P::ScaleY]),
        _ => return None,
    })
}

/// The row and column of `param`, 0 the main ones; `None`: it is no level.
fn place_of(param: LevelParam) -> Option<(usize, usize)> {
    let after = |n: u32| usize::try_from(n).ok()?.checked_add(1);
    Some(match param {
        LevelParam::Master => (0, 0),
        LevelParam::Output(output) => (0, after(output)?),
        LevelParam::Input(input) => (after(input)?, 0),
        LevelParam::Crosspoint { input, output } => (after(input)?, after(output)?),
        _ => return None,
    })
}

/// [`OscShow::live_value`](super::OscShow::live_value): the saved value with those of `live` (levels in
/// linear gain) over it. `file` as for [`inputs_of`].
pub fn live_value(
    ws: &Workspace,
    cue: &Cue,
    field: CueField,
    live: &[(LevelParam, f32)],
    file: Option<u16>,
) -> Option<Value> {
    let over = |mut rows: Vec<Vec<f64>>| {
        for (param, gain) in live {
            let at = place_of(*param).and_then(|(row, at)| rows.get_mut(row)?.get_mut(at));
            if let Some(at) = at {
                *at = shown_db(*gain);
            }
        }
        rows
    };
    let one = |place: (u8, u8)| {
        let saved = level(ws, &cue.kind, place)?;
        let param = level_param(place);
        let now = live.iter().find(|(p, _)| *p == param);
        Some(json!(now.map_or(saved, |(_, gain)| shown_db(*gain))))
    };
    match field {
        CueField::Level(Some(place)) => one(place),
        CueField::SliderLevel(Some(output)) => one((0, output)),
        CueField::SliderLevels => Some(json!(over(rows(ws, &cue.kind, 0)?).first()?)),
        CueField::Levels => Some(json!(over(rows(ws, &cue.kind, inputs_of(cue, file)?)?))),
        _ => {
            let now = |param: &LevelParam| live.iter().find(|(p, _)| p == param);
            let shown = |value: f32| value.to_string().parse::<f64>().ok();
            // The saved value of one, or of a pair in the order of its two.
            let mut saved = value(ws, cue, field)?;
            for (n, param) in live_params(field)?.iter().enumerate() {
                let Some(now) = now(param).and_then(|(_, value)| shown(*value)) else {
                    continue;
                };
                match saved.get_mut(n) {
                    Some(side) => *side = json!(now),
                    None => saved = json!(now),
                }
            }
            Some(saved)
        }
    }
}

/// A linear gain in dB, to the ten thousandth: past that a 32-bit gain has nothing to say, and a level set to
/// -20 reads as -20.
fn shown_db(gain: f32) -> f64 {
    if gain <= 0.0 {
        return SILENCE_DB;
    }
    let db = 20.0 * f64::from(gain).log10();
    ((db * 1e4).round() / 1e4 + 0.0).max(SILENCE_DB)
}

/// [`OscShow::live_stepped`](super::OscShow::live_stepped) from `now`. A step up from silence counts as for
/// [`level_stepped`]; no limit refuses.
pub fn live_stepped(ws: &Workspace, field: CueField, now: &Value, by: f64) -> Option<f64> {
    let now = now.as_f64()?;
    match field {
        CueField::Level(_) | CueField::SliderLevel(_) => {
            let limits = ws.settings.limits();
            let floor = limits.min_db.max(SILENCE_DB);
            if by == 0.0 || by < 0.0 && now <= floor {
                return Some(now);
            }
            Some(limits.apply(tidy(now.max(floor) + by)))
        }
        _ => match live_params(field)?.as_slice() {
            [LevelParam::Picture(param)] => Some(PictureParam::clamp(*param, tidy(now + by))),
            [LevelParam::Rate] => Some(tidy(now + by).clamp(MIN_PLAYBACK_RATE, MAX_PLAYBACK_RATE)),
            _ => None,
        },
    }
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
    if let CueField::PlaylistCrossfade | CueField::PlaylistCrossfadeDuration = field {
        let mut value = playlist_crossfade(kind)?.clone();
        match (field, to) {
            (CueField::PlaylistCrossfade, Setting::On(on)) => value.on = on,
            (CueField::PlaylistCrossfadeDuration, Setting::Seconds(time)) => value.duration = time,
            _ => return None,
        }
        return Some(CueProperty::Crossfade { value });
    }
    if let CueField::PlaylistLoop | CueField::PlaylistShuffle = field {
        let (mut loop_, mut shuffle) = playlist_switches(kind)?;
        match (field, to) {
            (CueField::PlaylistLoop, Setting::On(on)) => loop_ = on,
            (CueField::PlaylistShuffle, Setting::On(on)) => shuffle = on,
            _ => return None,
        }
        let value = GroupMode::Playlist { loop_, shuffle };
        return Some(CueProperty::GroupMode { value });
    }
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
        CueField::PlaylistCrossfade => playlist_crossfade(&cue.kind)?.on,
        CueField::PlaylistLoop => playlist_switches(&cue.kind)?.0,
        CueField::PlaylistShuffle => playlist_switches(&cue.kind)?.1,
        _ => return None,
    })
}

/// What `field` of `cue` reads, for what the workspace alone says; `None`: the cue has none, or it is not told here.
pub fn value(ws: &Workspace, cue: &Cue, field: CueField) -> Option<Value> {
    Some(match field {
        CueField::ContinueMode => json!(match cue.continue_mode {
            ContinueMode::DoNotContinue => 0,
            ContinueMode::AutoContinue => 1,
            ContinueMode::AutoFollow => 2,
        }),
        CueField::StartTime => match &cue.kind {
            CueKind::Audio { start_time, .. } => json!(start_time),
            CueKind::Video { timing, .. } => json!(timing.start_time),
            _ => return None,
        },
        // None set: the end of its file, which the workspace does not hold.
        CueField::EndTime => match &cue.kind {
            CueKind::Audio { end_time, .. } => json!((*end_time)?),
            CueKind::Video { timing, .. } => json!(timing.end_time?),
            _ => return None,
        },
        CueField::PlayCount => json!(match own_loop(&cue.kind)? {
            PlayCount::Times(n) => n.get(),
            PlayCount::Endless => 1,
            PlayCount::Skip => 0,
        }),
        CueField::Level(Some(place)) => {
            json!(level(ws, &cue.kind, place)?)
        }
        CueField::SliderLevel(Some(output)) => {
            json!(level(ws, &cue.kind, (0, output))?)
        }
        CueField::PreWait => json!(cue.pre_wait),
        CueField::PlaylistCrossfadeDuration => json!(playlist_crossfade(&cue.kind)?.duration),
        CueField::PostWait => json!(cue.effective_post_wait()),
        CueField::FadeType
        | CueField::FadeFrom
        | CueField::FadeTo
        | CueField::FadeNumberType
        | CueField::Fps => {
            let send = osc_message(ws, &cue.kind)?;
            match field {
                CueField::FadeType => json!(match send.fade_type {
                    NetworkFadeType::None => 0,
                    NetworkFadeType::Fade1d => 1,
                    NetworkFadeType::Fade2d => 2,
                }),
                CueField::FadeFrom => json!(send.fade_from),
                CueField::FadeTo => json!(send.fade_to),
                CueField::FadeNumberType => json!(match send.number_type {
                    NetworkNumberType::Integers => 0,
                    NetworkNumberType::Floats => 1,
                }),
                _ => json!(send.fps),
            }
        }
        CueField::Rate => json!(cue.kind.playback_rate()?),
        CueField::TargetMode => match cue.kind.target_type() {
            _ if !matches!(cue.kind, CueKind::Fade { .. } | CueKind::Reset { .. }) => {
                return None;
            }
            TargetType::Patch => json!(1),
            TargetType::Cue | TargetType::Invalid => json!(0),
        },
        geometry => {
            let g = match &cue.kind {
                CueKind::Video { geometry, .. } => geometry,
                // It has the rest too, but nothing of them shows on a text.
                CueKind::Text { geometry, .. } if takes(ws, cue, field) => geometry,
                _ => return None,
            };
            match geometry {
                CueField::Translation => json!([g.translation.x, g.translation.y]),
                CueField::TranslationX => json!(g.translation.x),
                CueField::TranslationY => json!(g.translation.y),
                CueField::Scale => json!([g.scale.x, g.scale.y]),
                CueField::ScaleX => json!(g.scale.x),
                CueField::ScaleY => json!(g.scale.y),
                CueField::Opacity => json!(g.opacity),
                CueField::Layer => json!(g.layer),
                CueField::FillStyle => json!(match g.fill_style {
                    FillStyle::Fit => 0,
                    FillStyle::Fill => 1,
                    FillStyle::Stretch => 2,
                }),
                CueField::CropTop => json!(g.crop.top),
                CueField::CropBottom => json!(g.crop.bottom),
                CueField::CropLeft => json!(g.crop.left),
                CueField::CropRight => json!(g.crop.right),
                _ => return None,
            }
        }
    })
}

/// What `/cue/{n}/duration` reports: a Wait or Fade cue's duration, an Audio or Video cue's
/// action length as the engine last reported it (`played`), 0 for a cue whose action is instant; `None`
/// (an error reply) for an Audio or Video cue whose length is unknown (not probed, missing,
/// looping until devamped, a still shown until stopped) and for a Group, whose length the
/// engine sends and no write or step changes, and a Network cue on a text or hex patch, which has no duration.
pub fn action_length(ws: &Workspace, cue: &Cue, played: Option<f64>) -> Option<f64> {
    match &cue.kind {
        CueKind::Wait { duration } | CueKind::Fade { duration, .. } => Some(*duration),
        // How long it resends or fades its message; 0 when it sends once.
        kind @ CueKind::Network { .. } => osc_message(ws, kind).map(|s| s.duration),
        // How long it fades its value; 0 when it sends once.
        CueKind::Midi { message, .. } => Some(if message.is_timed() {
            message.duration
        } else {
            0.0
        }),
        // Its typed duration; none while it runs until stopped.
        CueKind::Mic { duration, .. } => (*duration > 0.0).then_some(*duration),
        // A Video cue's: its movie's length or its still's typed duration, as the engine
        // reports it (none while unknown, or for a still shown until stopped).
        CueKind::Audio { .. } | CueKind::Video { .. } | CueKind::Text { .. } => played,
        CueKind::Group { .. } => None,
        // From its frames; none while it runs until stopped.
        CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } => end_frame.map(|end| rate.seconds_between(*start_frame, end)),
        CueKind::Memo
        | CueKind::Start { .. }
        | CueKind::Stop { .. }
        | CueKind::Pause { .. }
        | CueKind::Load { .. }
        | CueKind::Reset { .. }
        | CueKind::Devamp { .. }
        | CueKind::GoTo { .. }
        | CueKind::Arm { .. }
        | CueKind::Disarm { .. }
        | CueKind::Target { .. } => Some(0.0),
    }
}

/// [`OscShow::stepped`](super::OscShow::stepped); `file` is how long the cue's file is, where that is known.
pub fn stepped(
    ws: &Workspace,
    id: CueId,
    field: CueField,
    by: f64,
    file: Option<f64>,
) -> Option<f64> {
    let cue = ws.find_cue(id)?;
    if field == CueField::PlayCount && own_loop(&cue.kind)? == PlayCount::Endless {
        // It reads as 1, and a step from there would end the loop of a sound that plays.
        return None;
    }
    let now = match field {
        CueField::Duration => action_length(ws, cue, None)?,
        CueField::EndTime => match value(ws, cue, field) {
            Some(set) => set.as_f64()?,
            None => file?,
        },
        _ => value(ws, cue, field)?.as_f64()?,
    };
    if let Some(count) = field.choices() {
        let whole = by.fract() == 0.0;
        return whole.then(|| (now + by.rem_euclid(count.into())).rem_euclid(count.into()));
    }
    if let CueField::Level(_) | CueField::SliderLevel(_) = field {
        return level_stepped(ws.settings.limits(), now, by);
    }
    let to = Some(tidy(now + by)).filter(|to| to.is_finite())?;
    (field != CueField::Duration || by == 0.0 || lasts(&cue.kind, to)).then_some(to)
}

/// Whether a step may give a cue of `kind` the duration `to`. None at all is "until stopped" for a Mic or
/// Timecode cue, which a step down must never come to. A Timecode cue's is kept in whole frames of the day:
/// the step has to reach another one, and not be held at the last.
fn lasts(kind: &CueKind, to: f64) -> bool {
    match kind {
        CueKind::Mic { .. } => to > 0.0,
        CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } => rate.end_for(*start_frame, to).is_some_and(|end| {
            let held = rate.seconds_between(*start_frame, end);
            end > *start_frame
                && Some(end) != *end_frame
                && (held - to).abs() * rate.real_fps() < 0.75
        }),
        _ => true,
    }
}

/// A level `by` dB on. Silence is as far down as there is: a step up from it counts from the lowest level
/// heard, so it is never a jump, one down to that level or past it is silence, and one down from it is
/// refused (`None`), as one past the highest level is.
fn level_stepped(limits: LevelLimits, now: f64, by: f64) -> Option<f64> {
    let floor = limits.min_db.max(SILENCE_DB);
    if by == 0.0 {
        return Some(now);
    }
    if by < 0.0 && now <= floor {
        return None;
    }
    let to = tidy(now.max(floor) + by);
    let held = limits.apply(to);
    (to <= floor || held == to).then_some(held)
}

/// `value` to nine decimals, so that steps of a tenth do not add up to something beside the number shown.
fn tidy(value: f64) -> f64 {
    // Not -0, which would be shown so.
    format!("{value:.9}").parse().unwrap_or(value) + 0.0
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
