// SPDX-License-Identifier: GPL-3.0-or-later

//! Cue lists following incoming timecode (TRG-04, CUE-09) on the control thread. Each list
//! synced to a source gets a [`TimecodeFollower`]; each wake its source's code since the last
//! wake becomes readings dated on the audio clock, the follower decides, and its decisions are
//! carried out as transport actions at this wake's sample. A list's status goes to its clients
//! as `timecode_input` (docs/protocol.md).
//!
//! **LTC** is read from one channel of an input patch's device through a plain tap: the audio
//! thread only copies the channel into a ring (as it does for a Mic cue), and the bits are read
//! here. A frame read is dated on the audio clock by where its sample lies in what the input
//! has delivered: the input's sample 0 sits at an anchor, the lowest `now - delivered` seen (a
//! wake that comes just after a callback sees the least delay), allowed to rise slowly so an
//! input clock a little slower than the outputs' is followed, and set again at once when the
//! input dropped frames. An input may also lose sound without a word (callbacks the computer
//! had no time for): everything after comes later than the anchor says, for good. A delivery
//! that comes late may only be a late one, so while they do, the frames read are held, the
//! follower's clock running on by itself, until one comes on time (they are dated as ever) or
//! none has for [`LAG_SECONDS`] of sound (the anchor moves by the least they were late). So no
//! frame is ever dated wrongly, which would take the clock ahead and back again. **MTC** comes
//! from the MIDI thread's messages (quarter frames, full frames as SysEx), dated at the wake
//! that hands them over.
//!
//! A cue starts at the wake that finds the code past its trigger, from where it would be by
//! then (the follower's offset), so its sound lines up with the code whatever the wake's
//! lateness.

use std::collections::BTreeMap;

use openlab_audio::{InputTaps, LtcFrame, LtcTap};
use openlab_core::protocol::{
    LogKind, LogLevel, RuntimeChange, TimecodeInputProblem, TimecodeInputState,
    TimecodeInputStatus, TransportAction,
};
use openlab_core::{
    CueEngine, CueId, CueListId, CueState, FollowAction, FollowCues, FollowState, Input,
    InputPatchId, MtcFrame, MtcReader, SampleTime, TimecodeFollower, TimecodeFormat, TimecodeKind,
    TimecodeReading, Workspace, label_frame,
};

use super::DocCx;

/// Most readings a list holds between two wakes: MTC at 30 frames a second gives 60 a second,
/// so only a flood reaches it, and the rest of the flood is dropped.
const MAX_PENDING: usize = 256;
/// Most samples taken from an LTC tap in one wake: more than its ring holds.
const MAX_DRAIN: usize = 1 << 15;
/// An LTC input that has delivered [`UNREADABLE_SECONDS`] of sound louder than this with no
/// code locked is unreadable.
const SIGNAL_FLOOR: f32 = 0.01;
const UNREADABLE_SECONDS: f64 = 0.5;
/// How often a running list's status goes out as its frame moves, seconds.
const STATUS_EVERY: f64 = 0.1;
/// How far the LTC input's anchor may rise per sample delivered: an input clock up to this
/// much slower than the outputs' (200 ppm; real devices are within 100).
const ANCHOR_RISE: f64 = 2e-4;
/// Deliveries that all come this much later than the anchor says, and an output block more (by
/// which the audio clock steps), are late: more than a wake is after its callback.
const LAG_FLOOR: f64 = 0.01;
/// Sound that was lost, not late: every delivery late for this long and for
/// [`LAG_DELIVERIES`] of them.
const LAG_SECONDS: f64 = 0.1;
const LAG_DELIVERIES: u32 = 3;
/// The `source` of the log records of cues timecode starts.
const SOURCE: &str = "timecode";

/// What a list reads: a change starts it over.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    Ltc {
        patch: InputPatchId,
        channel: u16,
        format: TimecodeFormat,
    },
    Mtc {
        device: String,
        format: TimecodeFormat,
    },
}

impl Source {
    fn of(sync: &openlab_core::TimecodeSync) -> Option<Self> {
        if !sync.follows() {
            return None;
        }
        Some(match sync.kind {
            TimecodeKind::Ltc => Self::Ltc {
                patch: sync.input_patch?,
                channel: sync.channel,
                format: sync.format,
            },
            TimecodeKind::Mtc => Self::Mtc {
                device: sync.midi_device.clone()?,
                format: sync.format,
            },
        })
    }

    fn format(&self) -> TimecodeFormat {
        match self {
            Self::Ltc { format, .. } | Self::Mtc { format, .. } => *format,
        }
    }
}

/// One channel of an open input, read for LTC.
struct LtcIn {
    taps: InputTaps,
    tap: LtcTap,
    /// Input samples taken so far.
    fed: u64,
    /// The audio clock's sample of the input's sample 0, and `fed` when it was last moved.
    anchor: Option<(f64, u64)>,
    /// The stream's dropped frames as last seen: more means a gap in what was delivered.
    dropped: u64,
    /// Audio clock samples per input sample.
    ratio: f64,
    /// The input's rate.
    rate: u32,
    /// Since which input sample it has carried sound with no code locked.
    sound_since: Option<u64>,
    /// The reader's backwards words so far, and the input sample when the count last rose.
    backwards: u64,
    backwards_at: Option<u64>,
    /// The audio clock's sample up to which the input has delivered.
    heard: SampleTime,
    /// The last deliveries all came late.
    lag: Option<Lag>,
}

/// Deliveries coming later than the anchor says.
struct Lag {
    /// The least any was late, audio clock samples.
    least: f64,
    /// The input samples before the first of them, and how many there were.
    since: u64,
    deliveries: u32,
    /// The frames read from them, not dated yet.
    frames: Vec<LtcFrame>,
}

impl LtcIn {
    fn new(taps: InputTaps, tap: LtcTap, rate: u32, master: u32) -> Self {
        let dropped = taps.input_monitor().dropped_frames();
        Self {
            taps,
            tap,
            fed: 0,
            anchor: None,
            dropped,
            ratio: f64::from(master) / f64::from(rate.max(1)),
            rate: rate.max(1),
            sound_since: None,
            backwards: 0,
            backwards_at: None,
            heard: 0,
            lag: None,
        }
    }

    /// The anchor after `taken` samples more at `now`, and the frames to date by it: `frames`
    /// and any held before them, or none while the deliveries come late (`floor`: by more than
    /// this) and it is not told yet whether for good.
    fn settle(
        &mut self,
        now: SampleTime,
        taken: usize,
        gap: bool,
        floor: f64,
        mut frames: Vec<LtcFrame>,
    ) -> (f64, Vec<LtcFrame>) {
        let candidate = now as f64 - self.fed as f64 * self.ratio;
        let (before, at) = match self.anchor {
            Some(anchor) if !gap => anchor,
            _ => {
                self.lag = None;
                return (candidate, frames);
            }
        };
        let risen = before + (self.fed - at) as f64 * self.ratio * ANCHOR_RISE;
        let late = candidate - risen;
        // A wake that finds nothing new tells nothing: the next callback may be on its way.
        if taken == 0 {
            return (candidate.min(risen), frames);
        }
        if late <= floor {
            if let Some(lag) = self.lag.take() {
                frames.splice(0..0, lag.frames);
            }
            return (candidate.min(risen), frames);
        }
        let since = self.fed - taken as u64;
        let lag = self.lag.get_or_insert(Lag {
            least: late,
            since,
            deliveries: 0,
            frames: Vec::new(),
        });
        lag.least = lag.least.min(late);
        lag.deliveries += 1;
        if lag.frames.len() < MAX_PENDING {
            lag.frames.append(&mut frames);
        }
        let lasted = (self.fed - lag.since) as f64 >= LAG_SECONDS * f64::from(self.rate);
        if lasted && lag.deliveries >= LAG_DELIVERIES {
            let anchor = risen + lag.least;
            let frames = std::mem::take(&mut lag.frames);
            self.lag = None;
            return (anchor, frames);
        }
        (risen, Vec::new())
    }

    /// Takes what the input delivered since the last wake into readings at `format`'s labels,
    /// dated on the audio clock at `now`; returns the problem it shows, if any. `locked`: the
    /// list follows the code now. `block`: the audio clock's step.
    fn drain(
        &mut self,
        now: SampleTime,
        format: TimecodeFormat,
        locked: bool,
        block: SampleTime,
        out: &mut Vec<TimecodeReading>,
    ) -> Option<TimecodeInputProblem> {
        let mut frames: Vec<LtcFrame> = Vec::new();
        let (taken, peak) = self.tap.read(MAX_DRAIN, |f| frames.push(f));
        self.fed += taken as u64;
        let dropped = self.taps.input_monitor().dropped_frames();
        let gap = dropped != self.dropped;
        self.dropped = dropped;
        let floor = LAG_FLOOR * f64::from(self.rate) * self.ratio + block as f64;
        let (anchor, frames) = self.settle(now, taken, gap, floor, frames);
        self.anchor = Some((anchor, self.fed));
        // Held frames are not heard yet: they are no dropout (`note_undated`, too).
        if self.lag.is_none() {
            self.heard =
                (anchor + self.fed as f64 * self.ratio).clamp(0.0, now as f64) as SampleTime;
        }
        for f in &frames {
            if out.len() >= MAX_PENDING {
                break;
            }
            let samples = f.frame_samples * self.ratio;
            let nominal = nominal_of(f64::from(self.rate) / f.frame_samples.max(1.0));
            let frame =
                label_frame(format, f.hours, f.minutes, f.seconds, f.frames).saturating_add(1);
            out.push(TimecodeReading {
                frame,
                at: (anchor + f.at * self.ratio).max(0.0) as SampleTime,
                frame_samples: samples,
                stream: Some((nominal, f.drop_frame)),
                jump: false,
                ahead: 1,
            });
        }
        let backwards = self.tap.reader().backwards_words();
        if backwards != self.backwards {
            self.backwards = backwards;
            self.backwards_at = Some(self.fed);
        }
        let window = (UNREADABLE_SECONDS * f64::from(self.rate)) as u64;
        // A wake that finds nothing new (the input delivers a callback at a time) changes
        // nothing: only delivered silence or a lock clears the count.
        if locked || (taken > 0 && peak < SIGNAL_FLOOR) {
            self.clear();
            return None;
        }
        let since = (self.sound_since).or((taken > 0).then(|| self.fed - taken as u64))?;
        self.sound_since = Some(since);
        let reversed = self.backwards_at.is_some_and(|at| self.fed - at < window);
        match (reversed, self.fed - since >= window) {
            (true, _) => Some(TimecodeInputProblem::Backwards),
            (false, true) => Some(TimecodeInputProblem::Unreadable),
            (false, false) => None,
        }
    }
}

impl LtcIn {
    /// The code locked: what it heard before says nothing about it now.
    fn clear(&mut self) {
        self.sound_since = None;
        self.backwards_at = None;
    }
}

/// 24, 25 or 30: the labels of a stream running at `fps` (its video-speed twin included).
fn nominal_of(fps: f64) -> u32 {
    if fps < 24.5 {
        24
    } else if fps < 27.5 {
        25
    } else {
        30
    }
}

/// One following list.
struct Follow {
    source: Source,
    follower: TimecodeFollower,
    ltc: Option<LtcIn>,
    mtc: MtcReader,
    pending: Vec<TimecodeReading>,
    /// The MTC reader's refusals when it last read a frame.
    mtc_rejected: u64,
    problem: Option<TimecodeInputProblem>,
    /// What it last sent, and when.
    sent: Option<(TimecodeInputStatus, SampleTime)>,
}

impl Follow {
    fn new(source: Source) -> Self {
        let mtc = matches!(source, Source::Mtc { .. });
        Self {
            source,
            follower: TimecodeFollower::new(mtc),
            ltc: None,
            mtc: MtcReader::default(),
            pending: Vec::new(),
            mtc_rejected: 0,
            problem: None,
            sent: None,
        }
    }

    fn mtc_frame(&mut self, frame: Option<MtcFrame>, now: SampleTime, rate: u32) {
        let Source::Mtc { format, .. } = self.source else {
            return;
        };
        let Some(f) = frame else {
            if self.mtc.rejected != self.mtc_rejected {
                self.problem = Some(TimecodeInputProblem::Unreadable);
            }
            return;
        };
        self.mtc_rejected = self.mtc.rejected;
        if self.problem == Some(TimecodeInputProblem::Unreadable) {
            self.problem = None;
        }
        if self.pending.len() >= MAX_PENDING {
            return;
        }
        let fps = if f.drop_frame {
            30_000.0 / 1001.0
        } else {
            f64::from(f.nominal)
        };
        let frame = label_frame(format, f.hours, f.minutes, f.seconds, f.frames);
        self.pending.push(TimecodeReading {
            frame: frame.saturating_add(f.ahead),
            at: now,
            frame_samples: f64::from(rate) / fps,
            stream: Some((f.nominal, f.drop_frame)),
            jump: f.full,
            ahead: f.ahead,
        });
    }
}

/// A doc's following lists.
#[derive(Default)]
pub(super) struct TimecodeIn {
    lists: BTreeMap<CueListId, Follow>,
}

impl TimecodeIn {
    /// A snapshot went out: each list's status goes out again at the next wake, so a client
    /// that just connected sees it even while nothing about it changes.
    pub(super) fn resend(&mut self) {
        for follow in self.lists.values_mut() {
            follow.sent = None;
        }
    }
}

/// The cue engine's view of the cues, for the follower.
struct Look<'a> {
    ws: &'a Workspace,
    engine: &'a CueEngine,
}

impl FollowCues for Look<'_> {
    fn span(&self, cue: CueId) -> Option<f64> {
        self.engine.sequence_span(self.ws, cue)
    }

    fn active(&self, cue: CueId) -> bool {
        self.engine.state(cue).is_active()
    }

    fn paused(&self, cue: CueId) -> bool {
        self.engine.state(cue) == CueState::Paused
    }
}

impl super::Control {
    /// The timecode input override, for every doc.
    pub(super) fn set_timecode_input_disabled(&mut self, disabled: bool) {
        if self.eng.timecode_input_disabled == disabled {
            return;
        }
        self.eng.timecode_input_disabled = disabled;
        let text = if disabled {
            "timecode input disabled: incoming timecode starts nothing"
        } else {
            "timecode input enabled"
        };
        self.eng.log_override(text.to_owned());
    }
}

impl DocCx<'_> {
    /// Each wake: every list that follows timecode reads its source and acts.
    pub(super) fn timecode_inputs(&mut self, now: SampleTime) {
        let rate = self.eng.rate.get();
        let wanted: Vec<(CueListId, Source)> = (self.doc.model.ws().cue_lists.iter())
            .filter_map(|l| Some((l.id, Source::of(&l.timecode)?)))
            .collect();
        // Lists that no longer follow: forgotten, nothing stopped, the apps told once.
        let gone: Vec<CueListId> = (self.doc.timecode_in.lists.keys())
            .filter(|id| !wanted.iter().any(|(w, _)| w == *id))
            .copied()
            .collect();
        for list in gone {
            self.doc.timecode_in.lists.remove(&list);
            self.runtime(vec![RuntimeChange::TimecodeInput(TimecodeInputStatus {
                list,
                state: TimecodeInputState::Off,
                frame: None,
                freewheel_left: None,
                format_seen: None,
                problem: None,
            })]);
        }
        for (list, source) in wanted {
            let lists = &mut self.doc.timecode_in.lists;
            let follow = lists
                .entry(list)
                .or_insert_with(|| Follow::new(source.clone()));
            if follow.source != source {
                *follow = Follow::new(source);
            }
            self.read_ltc(list, now);
            self.step_list(list, now, rate);
        }
    }

    /// An LTC list's tap: made when its input is open, dropped when that stream goes, drained.
    fn read_ltc(&mut self, list: CueListId, now: SampleTime) {
        let (master, block) = (self.eng.rate.get(), self.eng.block);
        let ws = self.doc.model.ws();
        let Some(follow) = self.doc.timecode_in.lists.get_mut(&list) else {
            return;
        };
        let Source::Ltc {
            patch,
            channel,
            format,
        } = follow.source
        else {
            if let Source::Mtc { device, .. } = &follow.source {
                let listed = self.eng.midi.inputs().iter().any(|d| d == device);
                if !listed {
                    follow.problem = Some(TimecodeInputProblem::SourceMissing);
                } else if follow.problem == Some(TimecodeInputProblem::SourceMissing) {
                    follow.problem = None;
                }
            }
            return;
        };
        let device = ws.input_patches.iter().find(|p| p.id == patch);
        let open = device.and_then(|p| self.eng.inputs.table.get(&p.device));
        let usable = open.filter(|(_, o)| channel >= 1 && channel <= o.channels);
        let Some((_, open)) = usable else {
            follow.ltc = None;
            follow.problem = Some(TimecodeInputProblem::SourceMissing);
            return;
        };
        if follow
            .ltc
            .as_ref()
            .is_some_and(|l| !l.taps.same_stream(&open.taps))
        {
            follow.ltc = None;
        }
        if follow.ltc.is_none() {
            match open.taps.tap_plain(channel - 1) {
                Ok(tap) => {
                    let tap = LtcTap::new(tap, open.rate);
                    follow.ltc = Some(LtcIn::new(open.taps.clone(), tap, open.rate, master));
                }
                Err(_) => {
                    follow.problem = Some(TimecodeInputProblem::SourceMissing);
                    return;
                }
            }
        }
        if let Some(ltc) = follow.ltc.as_mut() {
            let locked = follow.follower.state() == FollowState::Running;
            let fed = ltc.fed;
            follow.problem = ltc.drain(now, format, locked, block, &mut follow.pending);
            if ltc.lag.is_some() && ltc.fed > fed {
                follow.follower.note_undated(now);
            }
        }
    }

    /// The follower's step for `list` and what it decided, carried out; its status sent.
    fn step_list(&mut self, list: CueListId, now: SampleTime, rate: u32) {
        let doc = &mut *self.doc;
        let ws = doc.model.ws();
        let Some(cue_list) = ws.cue_lists.iter().find(|l| l.id == list) else {
            return;
        };
        let Some(follow) = doc.timecode_in.lists.get_mut(&list) else {
            return;
        };
        let look = Look {
            ws,
            engine: doc.model.engine(),
        };
        let readings = std::mem::take(&mut follow.pending);
        // An input delivers a callback at a time: a frame still on its way is no dropout. With no
        // stream (its device gone) the code is not coming.
        let heard = follow.ltc.as_ref().map_or(now, |l| l.heard);
        // Switched off (Override Controls): the list still reads and reports the code, and does
        // nothing about it, its on-stop choice included.
        follow.follower.set_held(self.eng.timecode_input_disabled);
        let actions = (follow.follower).step(cue_list, &readings, now, heard, rate, &look);
        let format = follow.source.format();
        let state = follow.follower.state();
        // Locked at this wake: what the LTC input heard before no longer counts against it.
        if let (FollowState::Running, Some(ltc)) = (state, follow.ltc.as_mut()) {
            ltc.clear();
            if matches!(
                follow.problem,
                Some(TimecodeInputProblem::Unreadable | TimecodeInputProblem::Backwards)
            ) {
                follow.problem = None;
            }
        }
        let frame = follow.follower.position(now).map(|p| p.max(0.0) as u32);
        let status = TimecodeInputStatus {
            list,
            state: match state {
                FollowState::Waiting => TimecodeInputState::Waiting,
                FollowState::Running => TimecodeInputState::Running,
                FollowState::Freewheel { .. } => TimecodeInputState::Freewheel,
            },
            frame,
            freewheel_left: match state {
                FollowState::Freewheel { until } => {
                    Some(until.saturating_sub(now) as f64 / f64::from(rate))
                }
                _ => None,
            },
            format_seen: (follow.follower.stream())
                .and_then(|(n, df)| TimecodeFormat::of_stream(n, df)),
            problem: follow.problem,
        };
        let every = (STATUS_EVERY * f64::from(rate)) as SampleTime;
        let send = match &follow.sent {
            None => true,
            Some((old, at)) => {
                let moved = old.frame != status.frame;
                let same_kind = old.state == status.state
                    && old.problem == status.problem
                    && old.format_seen == status.format_seen
                    && old.frame.is_some() == status.frame.is_some();
                !same_kind || (moved && now.saturating_sub(*at) >= every)
            }
        };
        if send {
            follow.sent = Some((status.clone(), now));
        }
        if !actions.is_empty() {
            // One frame of code is one event.
            self.feed(Input::EventBegins, now);
            for action in actions {
                self.timecode_action(action, format, frame, now);
            }
            self.feed(Input::EventEnds, now);
        }
        if send {
            self.runtime(vec![RuntimeChange::TimecodeInput(status)]);
        }
    }

    fn timecode_action(
        &mut self,
        action: FollowAction,
        format: TimecodeFormat,
        frame: Option<u32>,
        now: SampleTime,
    ) {
        let at = frame.map_or_else(String::new, |f| format.labels().label(f));
        match action {
            FollowAction::Start { cue, offset } => {
                // An earlier start of this wake may have started it (a chain, a group): a start
                // now would be its second trigger.
                let engine = self.doc.model.engine();
                if engine.state(cue).is_active() || engine.event_touched(cue) {
                    return;
                }
                let label = self.cue_label(cue);
                self.record(
                    LogKind::Trigger,
                    LogLevel::Info,
                    format!("timecode {at}: {label}"),
                    Some(cue),
                    Some(SOURCE.to_owned()),
                );
                if offset > 0.0 {
                    self.timecode_transport(TransportAction::Load { cue, at: offset }, now);
                }
                self.timecode_transport(
                    TransportAction::Start {
                        cue,
                        audition: false,
                    },
                    now,
                );
            }
            FollowAction::StartList { list } => {
                let message = format!("timecode {at}: {}", self.list_label(list));
                self.record(
                    LogKind::Trigger,
                    LogLevel::Info,
                    message,
                    None,
                    Some(SOURCE.to_owned()),
                );
                self.timecode_transport(TransportAction::StartList { list }, now);
            }
            FollowAction::Pause { cue } => {
                self.timecode_transport(TransportAction::Pause { cue }, now)
            }
            FollowAction::Resume { cue } => {
                self.timecode_transport(TransportAction::Resume { cue }, now)
            }
            FollowAction::Stop { cue } => self.timecode_transport(
                TransportAction::Stop {
                    cue,
                    fade_out: None,
                },
                now,
            ),
        }
    }

    /// A quarter-frame message from MIDI input `device`, for the lists reading MTC from it.
    pub(super) fn timecode_quarter(&mut self, device: &str, data: u8) {
        let (now, rate) = (self.now(), self.eng.rate.get());
        for follow in self.doc.timecode_in.lists.values_mut() {
            if matches!(&follow.source, Source::Mtc { device: d, .. } if d == device) {
                let frame = follow.mtc.quarter(data);
                follow.mtc_frame(frame, now, rate);
            }
        }
    }

    /// A SysEx message from MIDI input `device`: a full frame moves the lists reading MTC
    /// from it.
    pub(super) fn timecode_sysex(&mut self, device: &str, bytes: &[u8]) {
        let (now, rate) = (self.now(), self.eng.rate.get());
        for follow in self.doc.timecode_in.lists.values_mut() {
            if matches!(&follow.source, Source::Mtc { device: d, .. } if d == device) {
                let full = matches!(bytes, [0xF0, 0x7F, _, 0x01, 0x01, ..]);
                let frame = follow.mtc.full(bytes);
                if full {
                    follow.mtc_frame(frame, now, rate);
                }
            }
        }
    }
}
