// SPDX-License-Identifier: GPL-3.0-or-later

//! Timecode input as the app shows it (TRG-04, CUE-09): a cue's timecode trigger written and
//! read, what a following list reads in words, and the rows of the Timecode Status window. Pure
//! rules over the store.

use openlab_core::protocol::{TimecodeInputState, TimecodeInputStatus, WireCueState};
use openlab_core::{
    Cue, CueId, CueKind, CueListId, TimecodeFormat, TimecodeKind, TimecodeStop, TimecodeSync,
    TimecodeTrigger, TriggerTimeFormat,
};

use crate::store::Store;
use crate::strings::{self, timecode as words};

/// The time as a trigger's field shows it: `1:00:00:00` (`;` before the frames at a drop-frame
/// format), or `1:00:00.00` for real time.
pub fn trigger_text(t: &TimecodeTrigger, format: TimecodeFormat) -> String {
    let (h, m, s, f) = (t.hours, t.minutes, t.seconds, t.fraction);
    match t.format {
        TriggerTimeFormat::RealTime => format!("{h}:{m:02}:{s:02}.{f:02}"),
        TriggerTimeFormat::Timecode => {
            let mark = if format.labels().drop_frame() {
                ';'
            } else {
                ':'
            };
            format!("{h}:{m:02}:{s:02}{mark}{f:02}")
        }
    }
}

/// The hours, minutes, seconds and frames (or hundredths) of a time typed in a trigger's field,
/// read from the right as the other time fields read: `10:00` is ten seconds, `5` five frames;
/// digits alone fill from the right two at a time (`1000000` is 1:00:00:00). In real time a decimal
/// point is the seconds' (`1:00:00.5` is half a second past the hour). `None` for anything else, or
/// a part out of range (frames below the list's rate, hundredths below 100).
pub fn parse_trigger(text: &str, real_time: bool, format: TimecodeFormat) -> Option<[u8; 4]> {
    let t = text.trim();
    if t.is_empty() || t.chars().count() > 16 {
        return None;
    }
    if real_time && let Some((whole, fraction)) = t.rsplit_once('.') {
        return decimal_time(whole, fraction);
    }
    let parts: Vec<String> = if t.bytes().all(|b| b.is_ascii_digit()) {
        if t.len() > 8 {
            return None;
        }
        let padded = if t.len().is_multiple_of(2) {
            t.to_owned()
        } else {
            format!("0{t}")
        };
        padded
            .as_bytes()
            .chunks(2)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect()
    } else {
        t.split([':', ';', '.']).map(str::to_owned).collect()
    };
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut values = Vec::with_capacity(4);
    for p in &parts {
        if p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        values.push(p.parse::<u8>().ok()?);
    }
    while values.len() < 4 {
        values.insert(0, 0);
    }
    let [h, m, s, f] = <[u8; 4]>::try_from(values).ok()?;
    let fraction_max = if real_time {
        100
    } else {
        format.labels().nominal_fps()
    };
    (h < 24 && m < 60 && s < 60 && u32::from(f) < fraction_max).then_some([h, m, s, f])
}

/// A real time with a decimal point, as the other time fields read one: `h:mm:ss` from the right
/// before it, a decimal fraction of a second after it, rounded to a hundredth.
fn decimal_time(whole: &str, fraction: &str) -> Option<[u8; 4]> {
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(fraction) {
        return None;
    }
    let lead: Vec<&str> = if whole.is_empty() {
        Vec::new()
    } else {
        whole.split([':', ';']).collect()
    };
    if lead.len() > 3 || !lead.iter().all(|p| digits(p) && p.len() <= 2) {
        return None;
    }
    let mut values: Vec<u32> = lead.iter().filter_map(|p| p.parse().ok()).collect();
    while values.len() < 3 {
        values.insert(0, 0);
    }
    let [h, m, s] = <[u32; 3]>::try_from(values).ok()?;
    let thousandths: u32 = format!("{fraction}00").get(..3)?.parse().ok()?;
    if m >= 60 || s >= 60 {
        return None;
    }
    let total = ((h * 60 + m) * 60 + s) * 100 + (thousandths + 5) / 10;
    if total >= 24 * 360_000 {
        return None;
    }
    let part = |v: u32| u8::try_from(v).ok();
    Some([
        part(total / 360_000)?,
        part(total / 6000 % 60)?,
        part(total / 100 % 60)?,
        part(total % 100)?,
    ])
}

/// Sets the trigger's time to frame `frame` (an index at `format`'s labels, as the engine reports
/// the code): its label, or for real time the hundredths at or just before it, so the trigger
/// fires on that frame.
pub fn take(t: &mut TimecodeTrigger, frame: u32, format: TimecodeFormat) {
    match t.format {
        TriggerTimeFormat::RealTime => {
            let seconds = f64::from(frame) / format.real_time_fps();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let hundredths = (seconds * 100.0 + 1e-6).floor().max(0.0) as u64;
            t.hours = u8::try_from((hundredths / 360_000).min(23)).unwrap_or(23);
            t.minutes = u8::try_from(hundredths / 6000 % 60).unwrap_or(0);
            t.seconds = u8::try_from(hundredths / 100 % 60).unwrap_or(0);
            t.fraction = u8::try_from(hundredths % 100).unwrap_or(0);
        }
        TriggerTimeFormat::Timecode => {
            let (h, m, s, f) = format.labels().fields(frame);
            t.hours = u8::try_from(h).unwrap_or(23);
            t.minutes = u8::try_from(m).unwrap_or(59);
            t.seconds = u8::try_from(s).unwrap_or(59);
            t.fraction = u8::try_from(f).unwrap_or(0);
        }
    }
}

/// The trigger written the other way (timecode or real time), keeping the moment it names.
pub fn rewrite(t: &mut TimecodeTrigger, to: TriggerTimeFormat, format: TimecodeFormat) {
    if t.format == to {
        return;
    }
    let frame = t.frame(format);
    t.format = to;
    take(t, frame, format);
}

/// The code a status reads, at the list's labels; a dashed label while none is read.
pub fn frame_text(status: Option<&TimecodeInputStatus>, format: TimecodeFormat) -> String {
    status
        .and_then(|s| s.frame)
        .map_or_else(|| words::NO_FRAME.to_owned(), |f| format.labels().label(f))
}

/// The format the code says it has, when it is not the list's.
pub fn mismatch(
    status: Option<&TimecodeInputStatus>,
    settings: &TimecodeSync,
) -> Option<TimecodeFormat> {
    status
        .and_then(|s| s.format_seen)
        .filter(|seen| settings.follows() && *seen != settings.format)
}

/// The list's state in a few words: not in sync (not following, no source, or waiting), in sync,
/// or freewheeling with the time left; a problem is said in its place.
pub fn state_text(status: Option<&TimecodeInputStatus>, settings: &TimecodeSync) -> String {
    if !settings.sync {
        return words::NOT_SYNCED.to_owned();
    }
    if !settings.follows() {
        return words::NO_SOURCE.to_owned();
    }
    if let Some(p) = status.and_then(|s| s.problem) {
        return words::problem(p).to_owned();
    }
    match status.map(|s| s.state) {
        Some(TimecodeInputState::Running) => words::RUNNING.to_owned(),
        Some(TimecodeInputState::Freewheel) => {
            words::freewheeling(status.and_then(|s| s.freewheel_left).unwrap_or(0.0))
        }
        _ => words::NOT_SYNCED.to_owned(),
    }
}

/// Whether a status has code arriving: running, or riding through a dropout.
pub fn has_code(status: Option<&TimecodeInputStatus>) -> bool {
    status.is_some_and(|s| {
        matches!(
            s.state,
            TimecodeInputState::Running | TimecodeInputState::Freewheel
        )
    })
}

/// The frame a Capture takes for a cue in a list with `settings`: the code arriving, or why
/// there is none (the words name the list).
pub fn capture_frame(
    settings: &TimecodeSync,
    status: Option<&TimecodeInputStatus>,
    list: &str,
) -> Result<u32, String> {
    if !settings.follows() {
        return Err(words::not_synced(list));
    }
    match status.filter(|s| has_code(Some(s))).and_then(|s| s.frame) {
        Some(frame) => Ok(frame),
        None => Err(words::no_code(list)),
    }
}

/// How the freewheel and lookback fields show a number of seconds: at most three places, no
/// trailing zeros.
pub fn seconds_text(v: f64) -> String {
    let text = format!("{v:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() || text == "-" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// A number of seconds typed in the freewheel or lookback field, `None` when it is not one in
/// `0..=max`.
pub fn parse_seconds(text: &str, max: f64) -> Option<f64> {
    let v: f64 = text.trim().parse().ok()?;
    (v.is_finite() && (0.0..=max).contains(&v)).then_some(v)
}

/// The list whose timecode a cue's trigger counts: the one it is in, or the list itself for a list's
/// stand-in.
pub fn list_of(store: &Store, cue: CueId) -> Option<&openlab_core::CueList> {
    let list = store.index().list_of(cue);
    store.list(list.unwrap_or(crate::lists::of(cue)))
}

/// The format of the list a cue is in (a new list's when it is not found).
pub fn format_of(store: &Store, cue: CueId) -> TimecodeFormat {
    list_of(store, cue)
        .map(|l| l.timecode.format)
        .unwrap_or_default()
}

/// The patch an LTC list reads, named as the Mic cue names its input patches.
fn patch_name(store: &Store, settings: &TimecodeSync) -> Option<String> {
    let id = settings.input_patch?;
    let patch = store
        .workspace()
        .input_patches
        .iter()
        .find(|p| p.id == id)?;
    Some(if patch.name.is_empty() {
        strings::settings::UNTITLED_PATCH.to_owned()
    } else {
        patch.name.clone()
    })
}

/// A list's kind and source in a few words: `MTC – Keys`, `LTC – Desk, channel 2`.
pub fn source_text(store: &Store, settings: &TimecodeSync) -> String {
    let kind = words::kind(settings.kind);
    let source = match settings.kind {
        TimecodeKind::Mtc => settings
            .midi_device
            .clone()
            .unwrap_or_else(|| words::NO_SOURCE_ITEM.to_owned()),
        TimecodeKind::Ltc => match settings.input_patch {
            None => words::NO_SOURCE_ITEM.to_owned(),
            Some(_) => patch_name(store, settings).map_or_else(
                || words::PATCH_GONE.to_owned(),
                |name| words::ltc_source(&name, settings.channel),
            ),
        },
    };
    words::source_line(kind, &source)
}

/// One cue list following timecode, as the Timecode Status window lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Incoming {
    pub list: CueListId,
    /// The list and its workspace.
    pub title: String,
    /// The list's name alone, which `title` begins with: a long one gives way before the
    /// workspace's.
    pub name: String,
    pub source: String,
    pub state: Option<TimecodeInputState>,
    pub problem: bool,
    pub code: String,
    /// The state in words, with the format warning.
    pub detail: String,
    pub mismatch: bool,
    /// While freewheeling: the share of the freewheel time left, 0 to 1.
    pub freewheel_left: Option<f64>,
    pub on_stop: TimecodeStop,
    /// When it began running; 0: not running.
    pub order: u64,
}

/// A Timecode cue sending, as the Timecode Status window lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub cue: CueId,
    pub title: String,
    pub workspace: String,
    pub code: String,
}

/// The store's lists that are synced or report a status, in list order.
pub fn incoming(store: &Store, workspace: &str) -> Vec<Incoming> {
    store
        .workspace()
        .cue_lists
        .iter()
        .filter_map(|list| {
            let settings = &list.timecode;
            let status = store.timecode_inputs.get(&list.id);
            if !settings.sync && status.is_none() {
                return None;
            }
            let seen = mismatch(status, settings);
            let off = store
                .status
                .as_ref()
                .is_some_and(|s| s.timecode_input_disabled);
            let mut detail = state_text(status, settings);
            // First, so that a narrow window keeps it.
            if off {
                detail = format!("{} \u{2013} {detail}", words::INPUT_OFF);
            }
            if let Some(seen) = seen {
                detail.push_str(" \u{2013} ");
                detail.push_str(&words::mismatch(seen, settings.format));
            }
            let freewheel_left = status
                .filter(|s| s.state == TimecodeInputState::Freewheel && settings.freewheel > 0.0)
                .map(|s| (s.freewheel_left.unwrap_or(0.0) / settings.freewheel).clamp(0.0, 1.0));
            Some(Incoming {
                list: list.id,
                title: words::list_in(&list.name, workspace),
                name: list.name.clone(),
                source: source_text(store, settings),
                state: status.map(|s| s.state),
                problem: status.is_some_and(|s| s.problem.is_some()),
                code: frame_text(status, settings.format),
                detail,
                mismatch: seen.is_some() || off,
                freewheel_left,
                on_stop: settings.on_stop,
                order: if has_code(status) {
                    store.timecode_run_since.get(&list.id).copied().unwrap_or(0)
                } else {
                    0
                },
            })
        })
        .collect()
}

/// The store's Timecode cues that are running, with the code each sends now: its start and the
/// time it has run, held at its end.
pub fn outgoing(store: &Store, workspace: &str) -> Vec<Outgoing> {
    let mut rows = Vec::new();
    // Depth first in list order, a group's children before the cues after it.
    let mut stack: Vec<&Cue> = store
        .workspace()
        .cue_lists
        .iter()
        .flat_map(|l| l.cues.iter())
        .collect();
    stack.reverse();
    let mut ordered = Vec::new();
    while let Some(cue) = stack.pop() {
        ordered.push(cue);
        stack.extend(cue.children().iter().rev());
    }
    for cue in ordered {
        let CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } = &cue.kind
        else {
            continue;
        };
        if store.state(cue.id).state != WireCueState::Running {
            continue;
        }
        let elapsed = store.progress.get(&cue.id).map_or(0.0, |p| p.elapsed);
        let mut frame = rate
            .end_for(*start_frame, elapsed.max(0.0))
            .unwrap_or(*start_frame);
        if let Some(end) = end_frame {
            frame = frame.min(*end);
        }
        let name = crate::cues::name(store, cue);
        let title = match cue.number.as_deref().filter(|n| !n.is_empty()) {
            Some(number) => format!("{number} \u{b7} {name}"),
            None => name.into_owned(),
        };
        rows.push(Outgoing {
            cue: cue.id,
            title,
            workspace: workspace.to_owned(),
            code: rate.label(frame),
        });
    }
    rows
}
