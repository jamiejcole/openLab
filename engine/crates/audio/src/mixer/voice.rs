// SPDX-License-Identifier: GPL-3.0-or-later

//! One playing voice: its play plan (slices, loops, devamps), fades, pause and resume, patch
//! moves, and reading its source into the mixer's scratch buffers.

use crate::fade_shape::FadeShape;
use crate::gain::{Curve, CurveRamp, DbParam, Fade, MAX_GAIN, Param, ramp_value, sanitize_gain};
use crate::meter::{Meters, next_epoch};
use crate::plan::{Plays, Slice, StreamLink, slice_loops};

use super::inserts::Inserts;
use super::outputs::Shut;
use super::render::deinterleave;
use super::{
    AdmittedEffects, EffectEvent, Event, FadeEnvelope, FaultLog, FinishReason, GainTarget, Outbox,
    SLIP_EVERY, SLIP_LEAST_SEGMENT, SampleTime, VoiceId, VoiceStart,
};

pub(super) enum ReadOutcome {
    Full,
    Underrun,
    Ended(FinishReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Devamp {
    Stop,
    /// `cut`: the disk stream was asked to stop unrolling the loop, so stale frames must be
    /// skipped once it says where the continuation starts.
    Continue {
        cut: bool,
        /// The voice plays the loop exit's buffer at the boundary (it existed when the devamp
        /// was accepted, and the disk stream was told so with the cut).
        exit: bool,
    },
}

/// A devamp cut accepted while the voice still waited for the disk stream's answer to the
/// previous cut: published once that answer is in (the link carries one cut at a time).
#[derive(Clone, Copy, Debug)]
struct Deferred {
    /// Voice frame of the boundary.
    at: u64,
    exit: bool,
    /// The voice has reached the boundary already.
    passed: bool,
}

/// The loop going on past where a devamp left it, faded out of into what follows: the exit
/// buffer, or with none the continuation the ring brings ([`StreamLink::blend`]). Where it is
/// is known on the boundary, whenever the disk stream gets to the cut.
#[derive(Clone, Copy, Debug)]
struct Blend {
    /// It is in the exit buffer the loop was played from (its entry, the frame in it), whose
    /// tail goes on past the frames played from it.
    from: Option<(usize, usize)>,
    /// Else it is the ring's next frames (the loop was played from the ring): the disk stream
    /// writes them before it cuts.
    ring: bool,
    /// Those frames were taken out of the ring into the start's `held` while the voice waited
    /// for the continuation behind them.
    held: bool,
    /// Faded into the exit buffer; else into the ring's continuation.
    exit: bool,
    done: usize,
    len: usize,
}

/// What happened at the end of a play.
enum Step {
    /// Next play or slice (a devamp's jump included): the file position may jump.
    Next,
    End,
}

/// A stretch of one read whose frames follow each other in the file: frame `j` of the read on
/// plays file frame `file` on (in the voice's table's frames).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Span {
    pub(super) j: usize,
    pub(super) file: u64,
}

/// An end that moved while the voice was heard ([`Voice::end_at`]): over `len` frames (the
/// de-zipper length, or the frames left if fewer, so the last frame is on the new end's fade)
/// the fade-out goes linearly from `from` to its level by the new end, so the moved end never
/// steps the gain. `done` of those frames have played.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Glide {
    pub(super) from: GlideFrom,
    pub(super) done: u64,
    pub(super) len: u64,
}

/// Where a [`Glide`] starts from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum GlideFrom {
    /// The fade-out by the old end (one past its last file frame; `None`: none).
    End(Option<u64>),
    /// A level held: an end moved again while the glide of an earlier move was under way, so
    /// it glides on from the level that glide had reached.
    Level(f32),
}

impl Glide {
    /// The fade-out's level on file frame `f` once `k` of the glide's frames have played,
    /// that one included (0: none, its level before it starts), the new end being `end`.
    fn level(
        &self,
        ramp: &mut CurveRamp,
        (fout, env): (Fade, &FadeEnvelope),
        f: u64,
        k: u64,
        end: Option<u64>,
    ) -> f32 {
        let old = match self.from {
            GlideFrom::End(e) => fade_out_at(ramp, fout, env, f, e),
            GlideFrom::Level(l) => l,
        };
        let new = fade_out_at(ramp, fout, env, f, end);
        let w = k as f32 / self.len.max(1) as f32;
        old + (new - old) * w.min(1.0)
    }
}

/// Where the frames of one read lie for the integrated fades (AUD-10): the fades are a function
/// of the file frame played, every pass. `first` is the table's first file frame (where the
/// fade-in stands at `in_before`), `end` one past its last (the fade-out ends on the frame
/// before, `out_after` short of silence; `None`: no fade-out). `glide` as it stood on the read's
/// first frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Lay {
    pub(super) first: u64,
    pub(super) end: Option<u64>,
    pub(super) glide: Option<Glide>,
}

/// A voice moving to another patch ([`CommandKind::MoveVoice`]): it plays into `from` and into
/// its new patch for `len` frames, `done` of them so far, crossfading from the one to the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Move {
    pub(super) from: usize,
    done: u64,
    len: u64,
}

impl Move {
    /// The new patch's share on frame `j` of the current segment (the old one's is `1 - g`).
    pub(super) fn gain(&self, j: usize) -> f32 {
        let k = self.done.saturating_add(j as u64);
        if k >= self.len {
            1.0
        } else {
            k as f32 / self.len as f32
        }
    }
}

/// A paused voice (CUE-05). The fade-out tail plays the frames that follow the pause point
/// without consuming them, so the voice resumes from exactly where it paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Paused {
    /// Sample the pause took effect on.
    at: SampleTime,
    /// Declick fade-out frames rendered so far, of `len`: the de-zipper length, or fewer if
    /// fewer frames could be peeked (0 for a voice paused before it was heard).
    pub(super) done: u64,
    pub(super) len: u64,
    /// Something of the voice had been rendered when it paused.
    heard: bool,
    /// Stopped while a tail was still sounding: the voice ends when the last tail does, and
    /// cannot be resumed.
    pub(super) stopped: bool,
    /// A live voice past its tail has taken the frames the tail peeked (see
    /// [`Voice::drain_live`]).
    drained: bool,
}

impl Paused {
    /// Declick gain of the tail's frame `j`: falls from 1 and is exactly 0 on frame `len - 1`.
    pub(super) fn gain(&self, j: u64) -> f32 {
        ramp_value(1.0, 0.0, j + 1, self.len, Curve::Linear)
    }
}

/// Where [`Voice::peek`] copies to: `input` (stride: its `stride`), or nowhere (only count the
/// frames).
#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    Input(usize),
    Count,
}

/// Position on the fade-in's ramp of file frame `f` (`None`: past it, full level). A frame
/// before where the fade-in begins plays at full level: only a start whose `in_before` does
/// not reach back to the fade's start could play one, and such a mistake must not silence it.
fn in_pos(fin: Fade, env: &FadeEnvelope, f: u64, first: u64) -> Option<u64> {
    if fin.frames == 0 {
        return None;
    }
    let pos = u64::try_from(i128::from(f) + i128::from(env.in_before) - i128::from(first)).ok()?;
    (pos < fin.frames).then_some(pos)
}

/// Position on the fade-out's ramp of file frame `f` with the play ending at `end`: the frame
/// `end - 1 - out_after` is at its last position, exactly silent (`None`: before the fade-out,
/// full level, or no fade-out or end).
fn out_pos(fout: Fade, env: &FadeEnvelope, f: u64, end: Option<u64>) -> Option<u64> {
    let end = end?;
    if fout.frames == 0 {
        return None;
    }
    let pos =
        i128::from(f) + 1 + i128::from(fout.frames) - i128::from(end) - i128::from(env.out_after);
    u64::try_from(pos).ok()
}

/// What the integrated fades `fade_in` and `fade_out` with `env` make of file frame `f` of a play
/// whose table starts on `first` and ends at `end`.
pub(crate) fn fades_at(
    (fade_in, fade_out, env): (Fade, Fade, &FadeEnvelope),
    f: u64,
    first: u64,
    end: Option<u64>,
) -> f32 {
    let at = |from, to, pos, fade: Fade| match &env.shape {
        Some(shape) => shape.value(from, to, pos, fade.frames),
        None => ramp_value(from, to, pos, fade.frames, fade.curve),
    };
    let rise = in_pos(fade_in, env, f, first).map_or(1.0, |p| at(0.0, 1.0, p, fade_in));
    let fall = out_pos(fade_out, env, f, end).map_or(1.0, |p| at(1.0, 0.0, p, fade_out));
    rise * fall
}

/// The integrated fade-out's gain on file frame `f` of a play ending at `end`, on the fade-out's
/// curve or the envelope's own shape.
fn fade_out_at(
    ramp: &mut CurveRamp,
    fout: Fade,
    env: &FadeEnvelope,
    f: u64,
    end: Option<u64>,
) -> f32 {
    match (out_pos(fout, env, f, end), &env.shape) {
        (None, _) => 1.0,
        (Some(pos), Some(shape)) => shape.value(1.0, 0.0, pos, fout.frames),
        (Some(pos), None) => ramp.value_of(1.0, 0.0, fout.frames, fout.curve, pos),
    }
}

/// Multiplies the fade-in into `gain`, whose first frame is file frame `f0`.
fn apply_fade_in(
    ramp: &mut CurveRamp,
    fin: Fade,
    env: &FadeEnvelope,
    gain: &mut [f32],
    f0: u64,
    first: u64,
) {
    if fin.frames == 0 {
        return;
    }
    let p0 = i128::from(f0) + i128::from(env.in_before) - i128::from(first);
    // Frames before the fade-in's start are left at full level (see `in_pos`).
    let lead = usize::try_from((-p0).max(0))
        .unwrap_or(usize::MAX)
        .min(gain.len());
    let rest = gain.get_mut(lead..).unwrap_or_default();
    let pos = u64::try_from(p0.max(0)).unwrap_or(u64::MAX);
    let k = usize::try_from(fin.frames.saturating_sub(pos))
        .unwrap_or(usize::MAX)
        .min(rest.len());
    let Some(head) = rest.get_mut(..k).filter(|h| !h.is_empty()) else {
        return;
    };
    match &env.shape {
        Some(shape) => shape.apply(0.0, 1.0, pos, fin.frames, head, |g, v| *g *= v),
        None => ramp.apply_of((0.0, 1.0, fin.frames, fin.curve), pos, head, |g, v| *g *= v),
    }
}

/// Multiplies the fade-out into `gain`, whose first frame is file frame `f0`, the play ending
/// at `end`.
fn apply_fade_out(
    ramp: &mut CurveRamp,
    fout: Fade,
    env: &FadeEnvelope,
    gain: &mut [f32],
    f0: u64,
    end: Option<u64>,
) {
    let Some(end) = end else { return };
    if fout.frames == 0 {
        return;
    }
    let p0 =
        i128::from(f0) + 1 + i128::from(fout.frames) - i128::from(end) - i128::from(env.out_after);
    // Frames before the fade-out are at full level.
    let lead = usize::try_from((-p0).max(0))
        .unwrap_or(usize::MAX)
        .min(gain.len());
    let Some(ramped) = gain.get_mut(lead..).filter(|r| !r.is_empty()) else {
        return;
    };
    let pos = u64::try_from(p0.max(0)).unwrap_or(u64::MAX);
    match &env.shape {
        Some(shape) => shape.apply(1.0, 0.0, pos, fout.frames, ramped, |g, v| *g *= v),
        None => ramp.apply_of((1.0, 0.0, fout.frames, fout.curve), pos, ramped, |g, v| {
            *g *= v
        }),
    }
}

/// What a hush has silenced of a voice for good ([`super::CommandKind::HushVoice`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Hush {
    No,
    /// What goes into its effects (`release`), which ring on.
    Input,
    /// All of it (`stop`).
    All,
}

pub(super) struct Voice {
    pub(super) id: VoiceId,
    /// `Some` while the voice is active; holds the source and goes back whole when it ends.
    pub(super) start: Option<Box<VoiceStart>>,
    pub(super) channels: usize,
    pub(super) patch: usize,
    skip: u64,
    /// Frames consumed after the skip.
    pub(super) pos: u64,
    /// The mixer sample the voice has been rendered up to: behind the clock only when a faulted
    /// block ended before the voice's turn.
    pub(super) upto: SampleTime,
    /// Frames taken from the ring so far, skips included (the devamp link's position unit).
    ring_pos: u64,
    /// Current slice-table entry, frames left in its current play, and plays after this one
    /// (`None` = infinite).
    entry: usize,
    left: u64,
    plays_left: Option<u64>,
    /// Plays of the current user slice completed so far.
    count: u64,
    /// Frames after the current play until the end; `None` = unbounded.
    tail: Option<u64>,
    devamp: Option<Devamp>,
    /// Devamped at this voice frame (`pos`); waiting for the disk stream to say where the
    /// continuation starts in the ring.
    awaiting: Option<u64>,
    /// See [`Deferred`].
    deferred: Option<Deferred>,
    /// The last read's stretches in the file, `spans[..nspans]`; preallocated for a block.
    pub(super) spans: Vec<Span>,
    pub(super) nspans: usize,
    /// See [`Glide`].
    pub(super) glide: Option<Glide>,
    /// The de-zipper length: a moved end's glide.
    pub(super) dezip: u64,
    /// Playing the start of a loop exit's continuation from its exit buffer (see
    /// [`StreamLink`]): entry it was made for, and frames of it played.
    exit: Option<(usize, usize)>,
    /// See [`Blend`]: from a devamp's boundary until faded.
    blend: Option<Blend>,
    fade_in: Fade,
    fade_out: Fade,
    envelope: FadeEnvelope,
    /// See [`VoiceStart::crossfade`].
    crossfade: Fade,
    /// Evaluators of the integrated fade-in and fade-out curves, and of the hand-over
    /// crossfade.
    env_in: CurveRamp,
    env_out: CurveRamp,
    env_cross: CurveRamp,
    pub(super) master: Param,
    /// See [`GainTarget::Duck`].
    pub(super) duck: DbParam,
    /// See [`GainTarget::DuckCap`].
    pub(super) duck_cap: Param,
    /// See [`GainTarget::PlaylistRise`] and [`GainTarget::PlaylistFall`], in this order.
    pub(super) playlist: [Param; 2],
    pub(super) stop: Param,
    pub(super) stop_end: Option<SampleTime>,
    /// See [`super::EffectCommand::Release`]: like `stop`, but on what goes into the effects.
    pub(super) release: Param,
    pub(super) release_end: Option<SampleTime>,
    /// What of it was hushed: `stop` or `release` is on its way to 0 or there, for good.
    pub(super) hush: Hush,
    /// Frames it still waits for its effects without a sound ([`VoiceStart::effects_within`]):
    /// `declick` is 0 meanwhile.
    pub(super) waits: u64,
    /// Its effects came in after such a wait, and nothing went through them yet.
    pub(super) fresh_fx: bool,
    pub(super) fx: Inserts,
    /// Its sound is over and it was reported finished (`start` is gone): only its effects
    /// ring, since this sample.
    pub(super) ringing: Option<SampleTime>,
    /// What the effects cost when it began to ring ([`super::inserts::EffectLoad`]).
    ring_cost: u64,
    /// One per cue output of the mixer; the first `width` are the voice's.
    pub(super) cue_out: Vec<Param>,
    /// Row-major `[input][cue output]`, a row per input as wide as `cue_out`.
    pub(super) xp: Vec<Param>,
    /// See [`GainTarget::Input`]: one per input channel the mixer allows.
    pub(super) in_gain: Vec<Param>,
    /// See [`GainTarget::Trim`].
    pub(super) trim: Param,
    /// See [`GainTarget::CueOutputTrim`]: one per cue output of the mixer.
    pub(super) out_trim: Vec<Param>,
    /// The cue outputs the voice uses: its start's, raised by a ramp naming a later one. Only
    /// these are rendered and metered.
    pub(super) width: usize,
    /// Cue outputs whose gains may differ from what a start leaves beyond its width (silent, no
    /// crosspoint, no ramp) in the rows of its `channels`: what the next start must reset. Only
    /// these cost a start anything.
    used: usize,
    /// Planar `[channel][frame]`, `stride` frames per channel.
    pub(super) input: Vec<f32>,
    /// Frames per channel of `input`: `max_block_frames` and one more, for the frame a
    /// segment that slips forward reads past its length.
    pub(super) stride: usize,
    /// Frames still to slip ([`super::CommandKind::SlipVoice`]): positive, further into the
    /// source than its output counts.
    pub(super) slip: i64,
    /// Output frames of credit to slip by: those played since it last slipped, less
    /// [`SLIP_EVERY`] for each frame slipped, kept to at most [`SLIP_EVERY`] between segments.
    pub(super) slip_gap: u64,
    /// Not yet rendered: gain sets apply without de-zipper.
    pub(super) fresh: bool,
    /// Resumed from silence (its tails and effects over) and not rendered since: nothing is heard, so
    /// a gain set with no fade of its own is there at once, as on its start sample.
    pub(super) hushed: bool,
    /// Whose it is ([`VoiceStart::show`]), and the send order of its start.
    pub(super) show: u64,
    pub(super) sent: u64,
    /// The cue outputs it is kept from in this segment ([`super::Patch::shut_to`]).
    pub(super) shut: Shut,
    pub(super) underrunning: bool,
    /// Frames missed to underruns and not yet told (`Event::UnderrunEnded`).
    pub(super) missed: u64,
    /// `Some` while paused; then nothing is read and no gain advances.
    pub(super) paused: Option<Paused>,
    /// Its end was moved behind where it is paused: over on the resume unless it moves on again.
    over: bool,
    /// Declick gain: ramps up from silence on resume, 1.0 otherwise.
    pub(super) declick: Param,
    /// See [`Move`].
    pub(super) moving: Option<Move>,
    /// A move asked for during `moving`'s crossfade: made when it ends.
    next_patch: Option<usize>,
    /// [`CommandKind::MoveVoice`]s taken since its start (wrapping), as reported in
    /// [`Event::MoveEnded`].
    pub(super) moves: u32,
    /// Devamp requests arrived while paused; the resume answers them.
    devamp_due: bool,
    /// Planar `[channel][frame]`, the de-zipper length per channel: what is left of the declick
    /// tails that resumes cut short, already at their own declick gain and integrated fade
    /// envelope. Frames `xdone..xlen` are still to be heard, one per sample, also while paused.
    pub(super) xbuf: Vec<f32>,
    pub(super) xstride: usize,
    pub(super) xdone: usize,
    pub(super) xlen: usize,
    /// Pool slot index: where this voice's meters live.
    pub(super) slot: usize,
    /// Meter epoch of the current id (see `meter.rs`).
    pub(super) epoch: u32,
    /// Peak per cue output since the last meter flush.
    pub(super) meter: Vec<f32>,
    /// Recent faults blamed on this voice (see [`FAULT_LIMIT`]).
    pub(super) faults: FaultLog,
    /// The Fade cue curves its gains' ramps follow ([`CommandKind::ShapedRamp`]), by slot; after
    /// the [`VOICE_SHAPES`] they share, one each for `playlist`.
    pub(super) fade_shapes: Box<[Option<FadeShape>]>,
}

/// Fade cue curves a voice keeps at once: as many different curves as may be moving its gains
/// together. One more waits for a slot no ramp follows.
pub(super) const VOICE_SHAPES: usize = 4;

impl Voice {
    pub(super) fn new(
        slot: usize,
        outputs: usize,
        max_channels: usize,
        block: usize,
        dezip: usize,
    ) -> Self {
        Voice {
            id: VoiceId(0),
            start: None,
            channels: 0,
            patch: 0,
            skip: 0,
            pos: 0,
            upto: 0,
            ring_pos: 0,
            entry: 0,
            left: 0,
            plays_left: None,
            count: 0,
            tail: None,
            devamp: None,
            awaiting: None,
            deferred: None,
            spans: vec![Span::default(); block.saturating_add(2)],
            nspans: 0,
            glide: None,
            dezip: dezip as u64,
            exit: None,
            blend: None,
            fade_in: Fade::NONE,
            fade_out: Fade::NONE,
            envelope: FadeEnvelope::default(),
            crossfade: Fade::NONE,
            env_in: CurveRamp::new(0.0, 1.0, 0, Curve::Linear),
            env_out: CurveRamp::new(1.0, 0.0, 0, Curve::Linear),
            env_cross: CurveRamp::new(0.0, 1.0, 0, Curve::Linear),
            master: Param::new(1.0),
            duck: DbParam::new(1.0),
            duck_cap: Param::new(MAX_GAIN),
            playlist: [Param::new(1.0); 2],
            stop: Param::new(1.0),
            stop_end: None,
            release: Param::new(1.0),
            release_end: None,
            hush: Hush::No,
            waits: 0,
            fresh_fx: false,
            fx: Inserts::new(),
            ringing: None,
            ring_cost: 0,
            cue_out: vec![Param::new(0.0); outputs],
            xp: vec![Param::new(0.0); max_channels * outputs],
            in_gain: vec![Param::new(1.0); max_channels],
            trim: Param::new(1.0),
            out_trim: vec![Param::new(1.0); outputs],
            width: 0,
            used: 0,
            input: vec![0.0; max_channels * (block + super::most_slip(block))],
            stride: block + super::most_slip(block),
            slip: 0,
            slip_gap: 0,
            fresh: false,
            hushed: false,
            show: 0,
            sent: 0,
            shut: Shut::default(),
            underrunning: false,
            missed: 0,
            paused: None,
            over: false,
            declick: Param::new(1.0),
            moving: None,
            next_patch: None,
            moves: 0,
            devamp_due: false,
            xbuf: vec![0.0; max_channels * dezip],
            xstride: dezip,
            xdone: 0,
            xlen: 0,
            fade_shapes: vec![None; VOICE_SHAPES + 2].into_boxed_slice(),
            slot,
            epoch: 0,
            meter: vec![0.0; outputs],
            faults: FaultLog::EMPTY,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.start.is_some() || self.ringing.is_some()
    }

    fn has_slices(&self) -> bool {
        self.start.as_ref().is_some_and(|s| !s.slices.is_empty())
    }

    /// Slice-table entry `k`; a voice without a table is one entry of `play_frames` (unbounded
    /// when `None`).
    fn slice(&self, k: usize) -> Option<Slice> {
        let s = self.start.as_ref()?;
        if s.slices.is_empty() {
            (k == 0).then_some(Slice {
                index: 0,
                start: 0,
                frames: s.play_frames.unwrap_or(u64::MAX),
                plays: Plays::Times(1),
            })
        } else {
            s.slices.get(k).copied()
        }
    }

    /// The first entry after `k` that belongs to a different user slice.
    fn next_slice_after(&self, k: usize) -> Option<usize> {
        let index = self.slice(k)?.index;
        let mut i = k + 1;
        while let Some(s) = self.slice(i) {
            if s.index != index {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// Starts entry `k`. Sums the later entries for the fade-out tail: O(`MAX_SLICES`) once per
    /// entry, never per loop.
    fn enter(&mut self, k: usize) {
        let Some(s) = self.slice(k) else { return };
        self.entry = k;
        self.left = s.frames;
        self.plays_left = match s.plays {
            Plays::Times(n) => Some(u64::from(n.saturating_sub(1))),
            Plays::Infinite => None,
        };
        self.retail();
    }

    /// Sums the frames after the current play for the fade-out tail: the current entry's plays
    /// left and every later entry. O(`MAX_SLICES`), once per entry or table change.
    fn retail(&mut self) {
        let Some(s) = self.slice(self.entry) else {
            self.tail = Some(0);
            return;
        };
        let mut tail = self.plays_left.map(|n| n.saturating_mul(s.frames));
        let mut i = self.entry + 1;
        while let (Some(t), Some(next)) = (tail, self.slice(i)) {
            tail = match next.plays {
                Plays::Times(n) => Some(t.saturating_add(next.frames.saturating_mul(u64::from(n)))),
                Plays::Infinite => None,
            };
            i += 1;
        }
        self.tail = tail;
    }

    /// Nothing more of it plays: the current play is its last, no entry follows, and it is
    /// over. Truncating keeps the table's memory: nothing is freed on the audio thread.
    fn end_here(&mut self) {
        self.over = false;
        self.left = 0;
        self.plays_left = Some(0);
        if let Some(s) = self.start.as_mut() {
            s.slices.truncate(self.entry.saturating_add(1));
        }
    }

    /// Its cue's end moved while it plays ([`CommandKind::EndAt`]): entry `k` becomes the
    /// table's last, `frames` long, and the voice ends where it reaches that (on its next frame
    /// if it is there already, so a paused voice ends when it resumes); `frames` 0 ends it on
    /// its next frame. Only an entry played once changes length, and only the last one grows
    /// (its disk stream writes the frames it gains). A fade-out the change cuts into or moves
    /// fades on from the gain the voice is at, as after a devamp, so the gain never jumps.
    pub(super) fn end_at(&mut self, k: usize, frames: u64) {
        let Some(slices) = self.start.as_ref().map(|s| &s.slices) else {
            return;
        };
        let len = slices.len();
        let Some(cur) = slices.get(k).copied() else {
            return;
        };
        let resized = frames != cur.frames;
        if (resized && cur.plays != Plays::Times(1)) || (frames > cur.frames && k + 1 != len) {
            return;
        }
        let before = self.out_end();
        // A glide still under way is where the gain is: the next one starts from the level it
        // gave the last frame played (`done` of its frames), not from the fade by `before`,
        // which it had not reached.
        let from = match self.glide {
            Some(g) if g.done < g.len => {
                let f = self.file_pos();
                let fades = (self.fade_out, &self.envelope);
                GlideFrom::Level(g.level(&mut self.env_out, fades, f, g.done, before))
            }
            _ => GlideFrom::End(before),
        };
        let played_in = cur.frames.saturating_sub(self.left);
        let past = frames == 0 || self.entry > k || (self.entry == k && played_in >= frames);
        // Paused, the end may move on again before the resume: the voice keeps its place (and
        // the fades of its tail) and is over only if the end is still behind it then.
        self.over = past && self.paused.is_some() && frames > 0 && self.entry == k;
        if self.over {
            return;
        }
        let keep = if past { self.entry } else { k };
        if let Some(s) = self.start.as_mut() {
            // Truncating keeps the table's memory: nothing is freed on the audio thread.
            s.slices.truncate(keep.saturating_add(1));
            if !past && let Some(e) = s.slices.get_mut(k) {
                e.frames = frames;
            }
        }
        if past {
            self.end_here();
            self.devamp = None;
        } else if self.entry == k {
            self.left = frames - played_in;
        }
        self.retail();
        // The fade-out follows the new end from here; once heard, it glides there.
        if self.out_end() != before && !self.fresh && self.fade_out.frames > 0 {
            let left = self.remaining().map_or(u64::MAX, |r| r.saturating_add(1));
            self.glide = Some(Glide {
                from,
                done: 0,
                len: self.dezip.min(left).max(1),
            });
        }
    }

    /// One past the table's last file frame: where the fade-out ends (`None`: no end).
    fn out_end(&self) -> Option<u64> {
        let s = self.start.as_ref()?;
        match s.slices.last() {
            Some(l) => Some(l.start.saturating_add(l.frames)),
            None => s.play_frames,
        }
    }

    /// Where this voice's frames lie for its fades now.
    fn lay(&self) -> Lay {
        Lay {
            first: self.slice(0).map_or(0, |s| s.start),
            end: self.out_end(),
            glide: self.glide,
        }
    }

    /// The file frame the next frame played is.
    fn file_pos(&self) -> u64 {
        match self.slice(self.entry) {
            Some(s) => s.start.saturating_add(s.frames.saturating_sub(self.left)),
            None => self.pos,
        }
    }

    /// The file frame the play after the current one starts on (`None`: none follows).
    fn next_play_file(&self) -> Option<u64> {
        let cur = self.slice(self.entry)?;
        if self.plays_left != Some(0) {
            return Some(cur.start);
        }
        self.slice(self.entry + 1).map(|s| s.start)
    }

    /// Starts the stretches of a read: its frame 0 is file frame `file`.
    fn spans_from(&mut self, file: u64) {
        self.nspans = 0;
        self.span_at(0, file);
    }

    /// Frame `j` of the read on is file frame `file` on. A stretch that has no frame yet is
    /// replaced, so there are never more stretches than frames read, plus one.
    fn span_at(&mut self, j: usize, file: u64) {
        let span = Span { j, file };
        let last = self.nspans.checked_sub(1);
        match last.and_then(|k| self.spans.get_mut(k)) {
            Some(s) if s.j == j => *s = span,
            _ => {
                if let Some(s) = self.spans.get_mut(self.nspans) {
                    *s = span;
                    self.nspans += 1;
                }
            }
        }
    }

    /// Frames left after the next frame to be played.
    pub(super) fn remaining(&self) -> Option<u64> {
        self.tail
            .map(|t| t.saturating_add(self.left.saturating_sub(1)))
    }

    /// Paused with nothing left to hear: its tail and the tails earlier resumes cut short are
    /// over.
    pub(super) fn tail_over(&self) -> bool {
        self.paused.is_some_and(|p| p.done >= p.len) && self.xdone >= self.xlen
    }

    /// [`Self::tail_over`], and nothing rings in its effects either.
    pub(super) fn silent(&self) -> bool {
        self.tail_over() && (self.fx.idle || !self.fx.active())
    }

    /// Its source is a live input's ring (see [`VoiceStart::live`]).
    pub(super) fn is_live(&self) -> bool {
        self.start.as_ref().is_some_and(|s| s.live)
    }

    /// A paused live voice past its tails takes (and drops) what its input wrote in `len`
    /// frames, as it would playing, and first the frames its tail peeked: its ring keeps the
    /// cushion of the input as it is now, and a resume plays on from there.
    pub(super) fn drain_live(&mut self, len: usize) {
        let ch = self.channels.max(1);
        let Some(s) = self.start.as_mut().filter(|s| s.live) else {
            return;
        };
        let tail = match self.paused.as_mut() {
            Some(p) if !p.drained => {
                p.drained = true;
                usize::try_from(p.len).unwrap_or(usize::MAX)
            }
            _ => 0,
        };
        let n = (s.source.slots() / ch).min(len.saturating_add(tail));
        if let Ok(chunk) = s.source.read_chunk(n * ch) {
            chunk.commit_all();
        }
    }

    /// Paused and not stopped: a resume applies.
    pub(super) fn resumable(&self) -> bool {
        self.paused.is_some_and(|p| !p.stopped)
    }

    /// Takes over a validated start on sample `t`, copying its routing into the voice's gains.
    pub(super) fn begin(&mut self, s: Box<VoiceStart>, t: SampleTime, meters: &Meters) {
        self.upto = t;
        // A new epoch: peaks the previous voice left unread stay its own.
        meters.flush_voice(self.slot, self.epoch, &mut self.meter);
        meters.retire(self.slot);
        self.epoch = next_epoch(self.epoch);
        meters.assign(self.slot, s.voice, self.epoch, true);
        self.id = s.voice;
        self.show = s.show;
        // The input rows an earlier voice of this slot had; no ramp reaches any other.
        let rows = self.channels.max(usize::from(s.channels));
        self.channels = usize::from(s.channels);
        self.patch = usize::from(s.patch);
        self.skip = s.skip_frames;
        self.pos = 0;
        self.ring_pos = 0;
        self.count = 0;
        self.devamp = None;
        self.awaiting = None;
        self.deferred = None;
        self.glide = None;
        self.nspans = 0;
        self.exit = None;
        self.blend = None;
        self.fade_in = s.fade_in;
        self.fade_out = s.fade_out;
        // A shape is two kilobytes: most voices have none, and then none is copied.
        self.envelope.shape = None;
        if s.envelope.shape.is_some() {
            self.envelope.shape = s.envelope.shape;
        }
        self.envelope.in_before = s.envelope.in_before;
        self.envelope.out_after = s.envelope.out_after;
        self.crossfade = s.crossfade;
        self.master.set(sanitize_gain(s.gain));
        self.duck.set(1.0);
        self.duck_cap.set(MAX_GAIN);
        for p in &mut self.playlist {
            p.set(1.0);
        }
        self.stop.set(1.0);
        self.stop_end = None;
        self.release.set(1.0);
        self.release_end = None;
        self.hush = Hush::No;
        if s.hushed {
            self.stop.set(0.0);
            self.hush = Hush::All;
        }
        self.slip = 0;
        self.slip_gap = 0;
        // The start routes its first `width` cue outputs; the rest start silent (gain 0, no
        // crosspoint): a ramp that names one later sets what it plays at, and one never named (a
        // muted or unlisted output of the cue) is never heard. Only the outputs and inputs an
        // earlier voice of this slot used are reset, so a start costs its own size, not the
        // mixer's.
        let (outs, width) = (self.cue_out.len(), s.cue_outputs.len());
        let reset = self.used.max(width);
        for (o, p) in self.cue_out.iter_mut().enumerate().take(reset) {
            p.set(s.cue_outputs.get(o).map_or(0.0, |g| sanitize_gain(*g)));
        }
        for (i, row) in self.xp.chunks_mut(outs).enumerate().take(rows) {
            let given = if i < self.channels {
                s.crosspoints
                    .get(i * width..(i + 1) * width)
                    .unwrap_or_default()
            } else {
                &[]
            };
            for (o, p) in row.iter_mut().enumerate().take(reset) {
                p.set(given.get(o).map_or(0.0, |g| sanitize_gain(*g)));
            }
        }
        // Trims and input levels are 1.0 unless the start says otherwise. Output trims are kept
        // past the width (a ramp may widen the voice to them), so they count as used.
        let trims = s.output_trims.len().min(outs);
        for (o, p) in self.out_trim.iter_mut().enumerate().take(reset.max(trims)) {
            p.set(s.output_trims.get(o).map_or(1.0, |g| sanitize_gain(*g)));
        }
        self.trim.set(sanitize_gain(s.trim));
        for (i, p) in self.in_gain.iter_mut().enumerate().take(rows) {
            p.set(s.inputs.get(i).map_or(1.0, |g| sanitize_gain(*g)));
        }
        self.width = width;
        self.used = width.max(trims);
        meters.widen(self.slot, width);
        self.fresh = true;
        self.hushed = false;
        self.underrunning = false;
        self.missed = 0;
        self.paused = None;
        self.over = false;
        self.waits = if s.effects.is_none() {
            s.effects_within
        } else {
            0
        };
        self.fresh_fx = false;
        self.declick.set(if self.waits > 0 { 0.0 } else { 1.0 });
        (self.xdone, self.xlen) = (0, 0);
        self.moving = None;
        self.next_patch = None;
        self.moves = 0;
        self.devamp_due = false;
        // Every gain was set above (none still ramps), so no slot is followed.
        for shape in &mut self.fade_shapes {
            *shape = None;
        }
        self.start = Some(s);
        self.enter(0);
    }

    /// The slot of `shape` among the voice's own, putting it in one no gain's ramp follows if it
    /// is not there. `None` when every slot is followed by a moving gain.
    pub(super) fn own_shape(&mut self, shape: &FadeShape) -> Option<u8> {
        if let Some(i) = self
            .fade_shapes
            .iter()
            .take(VOICE_SHAPES)
            .position(|s| s.as_ref() == Some(shape))
        {
            return u8::try_from(i).ok();
        }
        let followed = |i: usize| {
            std::iter::once(&self.master)
                .chain(&self.cue_out)
                .chain(&self.xp)
                .chain(&self.in_gain)
                .any(|p| p.shape().is_some_and(|s| usize::from(s) == i))
        };
        let free = (0..VOICE_SHAPES).find(|&i| !followed(i))?;
        *self.fade_shapes.get_mut(free)? = Some(*shape);
        u8::try_from(free).ok()
    }

    /// Moves gain `k` of `playlist` to `gain` over `frames`, on `shape` or else on `curve`. A shape
    /// has a slot of its own here, so no Fade cue's curves keep it from its curve.
    pub(super) fn ramp_playlist(
        &mut self,
        k: usize,
        gain: f32,
        fade: Fade,
        shape: Option<&FadeShape>,
        shapes: &mut crate::gain::Shapes,
    ) {
        let Some(p) = self.playlist.get_mut(k) else {
            return;
        };
        // Read before the slot it may be following takes the new shape.
        let from = p.current_own(shapes, &self.fade_shapes);
        let slot = shape.filter(|_| fade.frames > 0).and_then(|shape| {
            let i = VOICE_SHAPES.saturating_add(k);
            *self.fade_shapes.get_mut(i)? = Some(*shape);
            u8::try_from(i).ok()
        });
        p.ramp_shaped(from, gain.clamp(0.0, 1.0), fade.frames, fade.curve, slot);
    }

    /// Multiplies `gains` by the voice's gains of a playlist's blend over as many frames (`tmp`: as
    /// long). One at exactly 1.0 costs a look at it.
    pub(super) fn blend_in_playlist(
        &mut self,
        gains: &mut [f32],
        tmp: &mut [f32],
        shapes: &mut crate::gain::Shapes,
    ) {
        for p in &mut self.playlist {
            if p.steady() != Some(1.0) {
                p.fill_own(tmp, shapes, &self.fade_shapes);
                gains.iter_mut().zip(tmp.iter()).for_each(|(g, t)| *g *= t);
            }
        }
    }

    /// Both gains of a playlist's blend now, for a voice whose gains stand still.
    pub(super) fn playlist_now(&self, shapes: &mut crate::gain::Shapes) -> f32 {
        let own = &self.fade_shapes;
        (self.playlist.iter()).fold(1.0, |g, p| g * p.current_own(shapes, own))
    }

    /// Moves the gain `target` names to `gain` over `frames` with `curve`, as a `Ramp` does: the
    /// duck evenly in dB (it has no curve), every other gain on its curve, or on the voice's own
    /// Fade cue curve in slot `shape` ([`Self::own_shape`]).
    pub(super) fn ramp_gain(
        &mut self,
        target: GainTarget,
        gain: f32,
        frames: u64,
        curve: Curve,
        shape: Option<u8>,
        shapes: &mut crate::gain::Shapes,
    ) {
        if target == GainTarget::Duck {
            self.duck.ramp_to(gain, frames);
        } else if target == GainTarget::DuckCap
            && !self.duck_cap.is_ramping()
            && self.duck_cap.current() == MAX_GAIN
        {
            // The first cap a voice gets: no boost can be under way before it (the duck comes
            // with it), so it holds from its first sample.
            self.duck_cap.set(gain);
        } else {
            let Some(from) = self
                .param(target)
                .map(|p| p.current_own(shapes, &self.fade_shapes))
            else {
                return;
            };
            // `own_shape` only looks for slots that levels and input levels follow: a trim
            // never takes one.
            let shape = if target.is_plain() { None } else { shape };
            // A trim of an output the voice does not render yet is not heard: it is set at once
            // rather than held part way until a ramp widens the voice to it.
            let frames = match target {
                GainTarget::CueOutputTrim(o) if usize::from(o) >= self.width => 0,
                _ => frames,
            };
            if let Some(p) = self.param_mut(target) {
                p.ramp_shaped(from, gain, frames, curve, shape);
            }
        }
    }

    /// The gain `target` names, if the voice has it ([`Self::param_mut`] without widening).
    fn param(&self, target: GainTarget) -> Option<&Param> {
        let outs = self.cue_out.len();
        match target {
            GainTarget::Master => Some(&self.master),
            GainTarget::DuckCap => Some(&self.duck_cap),
            GainTarget::Duck => None,
            GainTarget::CueOutput(o) => self.cue_out.get(usize::from(o)),
            GainTarget::Crosspoint { input, output } => {
                let (i, o) = (usize::from(input), usize::from(output));
                if i >= self.channels || o >= outs {
                    return None;
                }
                self.xp.get(i * outs + o)
            }
            GainTarget::Input(i) => {
                let i = usize::from(i);
                (i < self.channels).then(|| self.in_gain.get(i)).flatten()
            }
            GainTarget::Trim => Some(&self.trim),
            GainTarget::CueOutputTrim(o) => self.out_trim.get(usize::from(o)),
            GainTarget::PlaylistRise | GainTarget::PlaylistFall => None,
        }
    }

    /// The gain `target` names, if the voice has it. Naming a cue output beyond the ones it
    /// uses widens it to that output (the caller publishes the new width to the meters).
    pub(super) fn param_mut(&mut self, target: GainTarget) -> Option<&mut Param> {
        let outs = self.cue_out.len();
        let o = match target {
            GainTarget::Master => return Some(&mut self.master),
            GainTarget::DuckCap => return Some(&mut self.duck_cap),
            // Not a `Param`: `ramp_gain` moves it.
            GainTarget::Duck => return None,
            // `ramp_playlist` moves them.
            GainTarget::PlaylistRise | GainTarget::PlaylistFall => return None,
            GainTarget::Input(i) => {
                let i = usize::from(i);
                return if i < self.channels {
                    self.in_gain.get_mut(i)
                } else {
                    None
                };
            }
            GainTarget::Trim => return Some(&mut self.trim),
            // A trim alone plays nothing, so it does not widen the voice; the next start resets
            // it.
            GainTarget::CueOutputTrim(o) => {
                let o = usize::from(o);
                if o < outs {
                    self.used = self.used.max(o + 1);
                }
                return self.out_trim.get_mut(o);
            }
            GainTarget::CueOutput(o) => usize::from(o),
            GainTarget::Crosspoint { input, output } => {
                if usize::from(input) >= self.channels {
                    return None;
                }
                usize::from(output)
            }
        };
        if o >= outs {
            return None;
        }
        self.width = self.width.max(o + 1);
        self.used = self.used.max(self.width);
        match target {
            GainTarget::CueOutput(_) => self.cue_out.get_mut(o),
            GainTarget::Crosspoint { input, .. } => self.xp.get_mut(usize::from(input) * outs + o),
            _ => None,
        }
    }

    fn link(&self) -> Option<&StreamLink> {
        self.start.as_ref().and_then(|s| s.link.as_deref())
    }

    /// Arms a devamp at the end of the current play (CT-16), also while an earlier devamp's
    /// loop exit is still playing. Ignored without a slice table, in a slice that does not loop, while a different devamp is
    /// pending, or when continuing out of a loop has no link.
    pub(super) fn request_devamp(&mut self, stop: bool, t: SampleTime, outbox: &mut Outbox) {
        let ignored = Event::DevampIgnored {
            voice: self.id,
            at: t,
        };
        if !self.has_slices() {
            outbox.emit(ignored);
            return;
        }
        // The same devamp again (the cue engine re-sends a pending one after a resume) is
        // answered again; a different one cannot be carried out as well.
        if let Some(pending) = self.devamp {
            if (pending == Devamp::Stop) == stop {
                self.announce_devamp(t, outbox);
            } else {
                outbox.emit(ignored);
            }
            return;
        }
        // Only a slice that loops is left, in any of its passes (QLab: a devamp of anything
        // else does nothing).
        let rest_of_loop = self.entry == 0 && self.start.as_ref().is_some_and(|s| s.in_loop);
        let table = self.start.as_ref().map_or(&[][..], |s| &s.slices);
        if !rest_of_loop && !slice_loops(table, self.entry) {
            outbox.emit(ignored);
            return;
        }
        let more_plays = self.plays_left != Some(0)
            || self
                .slice(self.entry + 1)
                .zip(self.slice(self.entry))
                .is_some_and(|(n, c)| n.index == c.index);
        let mode = if stop {
            Devamp::Stop
        } else if more_plays {
            // The ring already holds more plays of this loop; the disk stream must cut them.
            let at = self.pos.saturating_add(self.left);
            let target = self.next_slice_after(self.entry);
            let Some(link) = self.link() else {
                outbox.emit(ignored);
                return;
            };
            let exit = target
                .and_then(|k| link.exit(k))
                .is_some_and(|e| e.frames > 0);
            if self.awaiting.is_some() {
                // The link still carries the previous cut: send this one once it is answered.
                // Only one waits: a cut must never be dropped, or the disk stream would map
                // the next one from the wrong place.
                if self.deferred.is_some() {
                    outbox.emit(ignored);
                    return;
                }
                self.deferred = Some(Deferred {
                    at,
                    exit,
                    passed: false,
                });
            } else {
                link.request_cut(at, exit);
            }
            Devamp::Continue { cut: true, exit }
        } else {
            Devamp::Continue {
                cut: false,
                exit: false,
            }
        };
        self.devamp = Some(mode);
        self.announce_devamp(t, outbox);
    }

    /// Answers a devamp request applied on `t` with where the voice leaves the loop. A paused
    /// voice does not know that yet: its resume answers, once however many requests came in.
    fn announce_devamp(&mut self, t: SampleTime, outbox: &mut Outbox) {
        if self.paused.is_some() {
            self.devamp_due = true;
            return;
        }
        outbox.emit(Event::DevampScheduled {
            voice: self.id,
            at: t.saturating_add(self.left),
        });
    }

    /// Pauses on sample `t` with a declick tail of up to `dezip` frames: as many as can be
    /// peeked now, so the fade always reaches silence (none if nothing has been heard yet).
    /// Gains, fades and the stop fade freeze where they are. What is left of the tails earlier
    /// resumes cut short fades on.
    pub(super) fn pause(&mut self, t: SampleTime, dezip: usize) {
        if self.paused.is_some() || self.ringing.is_some() {
            return;
        }
        self.fx.idle = self.fresh;
        let len = if self.fresh {
            0
        } else {
            self.peek(0, dezip, Target::Count) as u64
        };
        self.paused = Some(Paused {
            at: t,
            done: 0,
            len,
            heard: !self.fresh,
            stopped: false,
            drained: false,
        });
    }

    /// Fills `gain` with what the tail frames of `p` from frame `j0` are heard at: `scale` times
    /// the falling declick ramp times the integrated fade envelope those frames have (`got` of
    /// them exist).
    pub(super) fn tail_gain(
        &mut self,
        p: Paused,
        j0: u64,
        got: usize,
        scale: f32,
        gain: &mut [f32],
    ) {
        for (j, x) in gain.iter_mut().enumerate() {
            *x = scale * p.gain(j0.saturating_add(j as u64));
        }
        // The tail plays on from the pause point, into the next play once this one is over
        // (a slice is far longer than a tail, so at most one seam falls in it).
        let left = self.left;
        match (j0.checked_sub(left), self.next_play_file()) {
            (None, next) => {
                self.spans_from(self.file_pos().saturating_add(j0));
                if let (Some(n), Ok(j)) = (next, usize::try_from(left - j0)) {
                    self.span_at(j, n);
                }
            }
            (Some(past), Some(n)) => self.spans_from(n.saturating_add(past)),
            (Some(_), None) => self.spans_from(self.file_pos()),
        }
        let lay = Lay {
            glide: self.glide.map(|g| Glide {
                done: g.done.saturating_add(j0),
                ..g
            }),
            ..self.lay()
        };
        self.apply_envelope(gain, self.pos.saturating_add(j0), got, &lay);
    }

    /// Keeps the rest of the tail `p`, which a resume cuts short, in `xbuf`, on top of what is
    /// left there of earlier tails: its frames at the declick gain and envelope they would have
    /// been heard at, so each tail fades on as it was however often the voice is paused and
    /// resumed meanwhile. `gain` is scratch, `block` frames long.
    fn keep_tail(&mut self, p: Paused, block: usize, gain: &mut [f32]) {
        let istride = self.stride;
        let (ch, stride) = (self.channels, self.xstride);
        let (done, len) = (self.xdone, self.xlen.min(stride));
        let kept = len.saturating_sub(done);
        let n = usize::try_from(p.len.saturating_sub(p.done))
            .unwrap_or(usize::MAX)
            .min(stride);
        for b in self.xbuf.chunks_exact_mut(stride).take(ch) {
            if done < len {
                b.copy_within(done..len, 0);
            }
            if let Some(rest) = b.get_mut(kept..) {
                rest.fill(0.0);
            }
        }
        (self.xdone, self.xlen) = (0, kept.max(n));
        let scale = self.declick.current();
        let mut off = 0;
        while off < n {
            let k = (n - off).min(block).min(gain.len());
            let Some(gain) = gain.get_mut(..k).filter(|g| !g.is_empty()) else {
                return;
            };
            let j0 = p.done.saturating_add(off as u64);
            let got = self.peek(j0, k, Target::Input(istride));
            self.tail_gain(p, j0, got, scale, gain);
            let Voice { input, xbuf, .. } = self;
            let kept = xbuf.chunks_exact_mut(stride);
            for (inp, b) in input.chunks(istride).zip(kept).take(ch) {
                let b = b.get_mut(off..).unwrap_or_default();
                for ((y, x), g) in b.iter_mut().zip(inp).zip(gain.iter()).take(got) {
                    *y += x * g;
                }
            }
            off += k;
        }
    }

    /// Moves to patch `to`, crossfading over `len` frames unless nothing of the voice is heard
    /// now (see [`CommandKind::MoveVoice`]).
    pub(super) fn move_to(&mut self, to: usize, len: u64) {
        if self.moving.is_some() {
            self.next_patch = (to != self.patch).then_some(to);
            return;
        }
        if to == self.patch {
            return;
        }
        let silent = self.fresh || self.silent();
        if !silent && len > 0 {
            self.moving = Some(Move {
                from: self.patch,
                done: 0,
                len,
            });
        }
        self.patch = to;
    }

    /// The move's crossfade has played `n` more frames: once it is over, the move that waited
    /// for it starts.
    pub(super) fn advance_move(&mut self, n: usize) {
        let Some(m) = self.moving.as_mut() else {
            return;
        };
        m.done = m.done.saturating_add(n as u64);
        if m.done < m.len {
            return;
        }
        let len = m.len;
        self.moving = None;
        if let Some(next) = self.next_patch.take() {
            self.move_to(next, len);
        }
    }

    /// Resumes on sample `t` as `id` (nothing if not paused; the caller leaves a voice stopped in
    /// its tail alone). Everything timed in samples (the stop fade's end) moves by the time spent
    /// paused. `scratch` holds `block` frames.
    pub(super) fn resume(
        &mut self,
        t: SampleTime,
        id: VoiceId,
        dezip: u64,
        block: usize,
        scratch: &mut [f32],
        outbox: &mut Outbox,
    ) {
        let (silent, over) = (self.silent(), self.tail_over());
        let Some(p) = self.end_pause(t) else {
            return;
        };
        self.hushed |= silent;
        // A hushed voice does not come back: what sounds of its pause goes on alone, below.
        let back = self.hush == Hush::No;
        if !back && (over || self.waits > 0) {
            self.release.set(0.0);
        }
        self.fx.resume(dezip);
        // Nothing heard yet, or resumed on the pause sample before any of the tail played: the
        // voice simply carries on. Otherwise fade in, crossfading with what is left of the tail.
        if p.heard && (p.done > 0 || p.len == 0) {
            if p.done < p.len {
                self.keep_tail(p, block, scratch);
            }
            self.declick.set(0.0);
            if self.waits == 0 && back {
                self.declick.ramp_to(1.0, dezip, Curve::Linear);
            }
        }
        if id != self.id {
            // Peaks so far belong to the old id; from here on they are the new id's.
            let meters = &outbox.shared.meters;
            meters.flush_voice(self.slot, self.epoch, &mut self.meter);
            meters.retire(self.slot);
            self.epoch = next_epoch(self.epoch);
            meters.assign(self.slot, id, self.epoch, true);
        }
        self.id = id;
        if let Some(s) = self.start.as_mut() {
            s.voice = id;
        }
        // A devamp asked for while paused is still answered: it leaves here, where it ends.
        if self.over {
            self.end_here();
            self.retail();
        }
        // Answers requests made while paused. A devamp answered before the pause is not
        // announced again: the cue engine re-sends it for the resumed id and gets its answer.
        if std::mem::take(&mut self.devamp_due) && self.devamp.is_some() {
            outbox.emit(Event::DevampScheduled {
                voice: id,
                at: t.saturating_add(self.left),
            });
        }
    }

    /// Ends the pause on sample `t`: everything timed in samples moves by the time it took.
    fn end_pause(&mut self, t: SampleTime) -> Option<Paused> {
        let p = self.paused.take()?;
        let paused = t.saturating_sub(p.at);
        for end in [&mut self.stop_end, &mut self.release_end] {
            *end = end.map(|e| e.saturating_add(paused));
        }
        Some(p)
    }

    /// A paused voice whose effects still sound is stopped on sample `t`: it is over, and they ring
    /// on (with what is left of its declick tail). `scratch` holds `block` frames.
    pub(super) fn stop_paused(
        &mut self,
        t: SampleTime,
        block: usize,
        scratch: &mut [f32],
        outbox: &mut Outbox,
    ) {
        let Some(p) = self.end_pause(t) else {
            return;
        };
        if p.done < p.len {
            self.keep_tail(p, block, scratch);
        }
        self.ring(t, FinishReason::Stopped, outbox);
    }

    /// The voice's sound is over on sample `at`, but its effects ring on. It is finished for all but
    /// them: its start goes back, so its stream or input is let go.
    pub(super) fn ring(&mut self, at: SampleTime, reason: FinishReason, outbox: &mut Outbox) {
        let Some(start) = self.start.take() else {
            return;
        };
        self.ringing = Some(at);
        self.release_end = None;
        // Declick tails that still sound do so at the level the release had.
        let released = self.release.current();
        self.release.set(released);
        (self.missed, self.underrunning) = (0, false);
        self.fx.ring(outbox);
        self.ring_cost = self.fx.cost();
        let load = &outbox.shared.effects;
        load.ring(self.slot, self.id, self.ring_cost);
        outbox.give_back(start);
        outbox.emit(Event::VoiceFinished {
            voice: self.id,
            at,
            reason,
        });
    }

    /// Whether something has stopped it already: it is fading out, or ends with its pause's tail.
    fn stopping(&self) -> bool {
        self.stop_end.is_some()
            || self.release_end.is_some()
            || self.paused.is_some_and(|p| p.stopped)
    }

    /// Stops it on sample `t` as [`super::CommandKind::StopVoice`] says. `scratch` holds `block`
    /// frames.
    pub(super) fn stop(
        &mut self,
        t: SampleTime,
        fade: Fade,
        dezip: u64,
        block: usize,
        scratch: &mut [f32],
        outbox: &mut Outbox,
    ) {
        let silent = self.silent();
        if self.paused.is_some() && !silent && self.fx.active() {
            // Its echoes still sound: they fade out, with the declick at least.
            self.stop_paused(t, block, scratch, outbox);
            self.fade_out(t, Fade::new(fade.frames.max(dezip), fade.curve));
        } else if let Some(p) = self.paused.as_mut().filter(|_| !silent) {
            // Still fading out: any stop, faded or not, ends the voice with its
            // tail, the fade it is already making.
            p.stopped = true;
        } else if fade.frames == 0 || self.paused.is_some() {
            // A paused voice past its tail is silent already.
            self.finish(t, FinishReason::Stopped, outbox);
        } else {
            self.fade_out(t, fade);
        }
    }

    /// [`super::CommandKind::StopShow`] on sample `t`: cut, and whether nothing had stopped it
    /// before.
    pub(super) fn sweep(
        &mut self,
        t: SampleTime,
        dezip: u64,
        block: usize,
        scratch: &mut [f32],
        outbox: &mut Outbox,
    ) -> bool {
        let stray = !self.stopping();
        self.stop(t, Fade::NONE, dezip, block, scratch, outbox);
        stray
    }

    /// Whether it is over by sample `t`, being faded out already.
    pub(super) fn gone_by(&self, t: SampleTime) -> bool {
        self.stop_end.is_some_and(|e| e <= t)
    }

    /// Plays through `effects` from sample `t` on ([`super::EffectCommand::Replace`]).
    pub(super) fn take_effects(
        &mut self,
        effects: Option<Box<AdmittedEffects>>,
        t: SampleTime,
        dezip: u64,
        outbox: &mut Outbox,
    ) {
        let waited = self.waits > 0;
        let silent = self.fresh || waited || self.silent();
        if waited {
            self.waits = 0;
            if self.fresh {
                self.declick.set(1.0);
            } else {
                self.declick.ramp_to(1.0, dezip, Curve::Linear);
                self.fresh_fx = true;
            }
        }
        if self.paused.is_some() && silent {
            // New effects hold nothing until it resumes.
            self.fx.idle = true;
        }
        let fits = self
            .fx
            .replace(effects, self.channels, silent, dezip, outbox);
        if !fits {
            outbox.effects_faulted(self.id, t);
        }
    }

    /// Fades out what is heard over `frames` from sample `t`; the voice ends there, and nothing of it
    /// rings on.
    pub(super) fn fade_out(&mut self, t: SampleTime, fade: Fade) {
        self.fall(false, fade);
        self.stop_end = Some(t.saturating_add(fade.frames));
    }

    /// What goes into its effects fades out over `fade` from sample `t`; they ring on.
    pub(super) fn release_out(&mut self, t: SampleTime, fade: Fade) {
        self.fall(true, fade);
        self.release_end = Some(t.saturating_add(fade.frames));
    }

    /// `stop`, or with `input` `release`, goes to 0 over `fade`, unless a hush has it there sooner.
    fn fall(&mut self, input: bool, fade: Fade) {
        let (gain, hushed) = match input {
            true => (&mut self.release, self.hush == Hush::Input),
            false => (&mut self.stop, self.hush == Hush::All),
        };
        if !hushed || gain.left() > fade.frames {
            gain.ramp_to(0.0, fade.frames, fade.curve);
        }
    }

    /// Falls silent for good as [`super::CommandKind::HushVoice`] says.
    pub(super) fn hush(&mut self, fade: Fade, ring: bool, dezip: u64) {
        let input = ring && self.hush < Hush::All;
        if input && self.ringing.is_some() {
            return;
        }
        // Nothing of it is heard yet, or in its pause any more.
        let unheard = (self.fresh && fade.frames == 0) || self.silent();
        let gain = if input {
            &mut self.release
        } else {
            &mut self.stop
        };
        let frames = fade.frames.max(dezip);
        if unheard {
            gain.set(0.0);
        } else if !gain.is_ramping() || gain.left() > frames {
            // One a stop has falling already goes on if it is over sooner.
            gain.ramp_to(0.0, frames, fade.curve);
        }
        self.hush = self.hush.max(if input { Hush::Input } else { Hush::All });
    }

    /// How many frames this segment of `len` output frames slips (see
    /// [`super::CommandKind::SlipVoice`]): positive further, negative less, 0 none. At most one
    /// frame for each [`SLIP_EVERY`] of credit the segment ends with (`slip_gap` plus `len`), and
    /// never more than asked. Only a whole segment (`live == len`, nothing cut by a stop) of at
    /// least [`SLIP_LEAST_SEGMENT`] frames, with no kept tail sounding, reading straight from
    /// the ring (no exit buffer, no continuation awaited) within the current play (`left`: no
    /// boundary, so no event moves) and with the ring holding every frame it asks.
    pub(super) fn slip_now(&self, live: usize, len: usize) -> i64 {
        let ch = self.channels.max(1);
        let credit = (self.slip_gap.min(SLIP_EVERY) + len as u64) / SLIP_EVERY;
        let most = credit
            .min(self.slip.unsigned_abs())
            .min(super::most_slip(len) as u64);
        let ok = most > 0
            && live == len
            && len >= SLIP_LEAST_SEGMENT
            && self.xdone >= self.xlen
            && self.exit.is_none()
            && self.awaiting.is_none()
            && self.deferred.is_none()
            && self.left > len as u64 + most;
        let Some(src) = self.start.as_ref().map(|s| &s.source).filter(|_| ok) else {
            return 0;
        };
        // `most` is at most a segment's thousands plus one: it fits.
        let k = i64::try_from(most).unwrap_or(0) * self.slip.signum();
        let ask = (len as u64).saturating_add_signed(k);
        let held = (src.slots() / ch) as u64;
        if held >= ask.saturating_add(self.skip) {
            k
        } else {
            0
        }
    }

    /// Spreads the `read` frames at the start of each channel of `input` over `len` (one more
    /// or one fewer), its first and last frames kept where they are and those between read by
    /// straight-line interpolation: the source's position moves on evenly through the segment,
    /// so nothing steps.
    pub(super) fn stretch(&mut self, read: usize, len: usize) {
        let (Some(gaps), Some(span)) = (len.checked_sub(1), read.checked_sub(1)) else {
            return;
        };
        if gaps == 0 || read == len {
            return;
        }
        let at = |j: usize| {
            let num = j.saturating_mul(span);
            (num / gaps, (num % gaps) as f32 / gaps as f32)
        };
        let stride = self.stride;
        for c in self.input.chunks_mut(stride).take(self.channels) {
            let mut one = |j: usize| {
                let (i, f) = at(j);
                let a = c.get(i).copied().unwrap_or(0.0);
                let b = c.get(i + 1).copied().unwrap_or(a);
                if let Some(y) = c.get_mut(j) {
                    *y = if f == 0.0 { a } else { a + (b - a) * f };
                }
            };
            // Squeezing reads at or ahead of where it writes, stretching at or behind: each
            // goes the way that reads only frames not yet written.
            if read > len {
                (0..len).for_each(&mut one);
            } else {
                (0..len).rev().for_each(&mut one);
            }
        }
    }

    /// Copies up to `n` frames that will play next, starting `from` frames ahead, into `to`
    /// without consuming them (an `rtrb` read chunk dropped uncommitted leaves the ring as it
    /// was). Stops where the ring (or a loop exit's buffer) runs out and, when only counting, at
    /// the voice's end and at a devamp boundary; the rest up to `n` is silence. Returns the
    /// frames copied or counted.
    pub(super) fn peek(&mut self, from: u64, n: usize, to: Target) -> usize {
        let ch = self.channels;
        let limit = match to {
            // A tail measured when the voice paused: a devamp accepted since must not cut it
            // short at the end of the play, so it plays the frames the ring held then.
            Target::Input(_) => u64::MAX,
            // A pending devamp jumps at the end of this play; beyond it only the exit could be
            // peeked.
            Target::Count if self.devamp.is_some() || self.exit.is_some() => self.left,
            Target::Count => self.remaining().map_or(u64::MAX, |r| r.saturating_add(1)),
        };
        let want = usize::try_from(limit.saturating_sub(from))
            .unwrap_or(usize::MAX)
            .min(n);
        let from = usize::try_from(from).unwrap_or(usize::MAX);
        let Voice {
            start,
            input,
            exit,
            awaiting,
            skip,
            ..
        } = self;
        let (mut input, block) = match to {
            Target::Input(block) => (Some(input), block),
            Target::Count => (None, 0),
        };
        let mut got = 0;
        if let Some((target, done)) = *exit {
            if let Some(e) = start
                .as_ref()
                .and_then(|s| s.link.as_deref())
                .and_then(|l| l.exit(target))
            {
                let first = done.saturating_add(from);
                got = e.frames.saturating_sub(first).min(want);
                if let Some(src) = e.samples.get(first * ch..(first + got) * ch) {
                    if let Some(input) = input.as_mut() {
                        deinterleave(src, &[], ch, input, block, 0);
                    }
                } else {
                    got = 0;
                }
            }
        } else if awaiting.is_none()
            && let Some(src) = start.as_mut().map(|s| &mut s.source)
        {
            // Frames still to be skipped come first in the ring.
            let first = usize::try_from(*skip)
                .unwrap_or(usize::MAX)
                .saturating_add(from);
            let avail = src.slots() / ch;
            got = avail.saturating_sub(first).min(want);
            if input.is_none() {
                // Counting only.
            } else if got > 0
                && let Ok(chunk) = src.read_chunk((first + got) * ch)
            {
                let (a, b) = chunk.as_slices();
                let skip = first * ch;
                if let Some(input) = input.as_mut() {
                    let b = b.get(skip.saturating_sub(a.len())..).unwrap_or_default();
                    let a = a.get(skip..).unwrap_or_default();
                    deinterleave(a, b, ch, input, block, 0);
                }
                // Dropped without a commit: nothing is consumed.
            } else {
                got = 0;
            }
        }
        if let Some(input) = input {
            for c in 0..ch {
                if let Some(rest) = input.get_mut(c * block + got..c * block + n) {
                    rest.fill(0.0);
                }
            }
        }
        got
    }

    /// The current play ended just before sample `at`.
    fn boundary(&mut self, at: SampleTime, outbox: &mut Outbox) -> Step {
        let Some(cur) = self.slice(self.entry) else {
            return Step::End;
        };
        let voice = self.id;
        // Voices without a slice table report only VoiceFinished, and a guest's no slices and
        // loops: a short loop's would crowd the others' events out of the queue.
        let guest = self.start.as_ref().is_some_and(|s| s.guest);
        let events = self.has_slices() && !guest;
        let mut emit = |e: Event| {
            if events {
                outbox.emit(e);
            }
        };
        let slice_ended = Event::SliceEnded {
            voice,
            at,
            slice: cur.index,
        };
        match self.devamp.take() {
            Some(Devamp::Stop) => {
                emit(slice_ended);
                return Step::End;
            }
            Some(Devamp::Continue { cut, exit }) => {
                emit(slice_ended);
                let Some(target) = self.next_slice_after(self.entry) else {
                    return Step::End;
                };
                if cut {
                    let len = self.link().map_or(0, StreamLink::blend);
                    let from = self.exit;
                    // The ring goes on with the loop unless it waits for an earlier cut.
                    let ring = from.is_none()
                        && self.awaiting.is_none()
                        && self.deferred.is_none()
                        && self.skip == 0;
                    self.blend = (len > 0 && (from.is_some() || ring)).then_some(Blend {
                        from,
                        ring,
                        held: false,
                        exit,
                        done: 0,
                        len,
                    });
                    match self.deferred.as_mut() {
                        Some(d) => d.passed = true,
                        None => self.awaiting = Some(self.pos),
                    }
                    // Play the continuation's start from its exit buffer while the stale
                    // frames are skipped and the stream refills the ring behind them. Without
                    // one (not built), the ring waits for the continuation.
                    self.exit = exit.then_some((target, 0));
                }
                self.count = 0;
                self.enter(target);
                return Step::Next;
            }
            None => {}
        }
        let looped = Event::LoopReached {
            voice,
            at,
            slice: cur.index,
            count: self.count + 1,
        };
        if self.plays_left != Some(0) {
            self.plays_left = self.plays_left.map(|n| n - 1);
            self.left = cur.frames;
            self.tail = self.tail.map(|t| t.saturating_sub(cur.frames));
            self.count += 1;
            emit(looped);
            return Step::Next;
        }
        let Some(next) = self.slice(self.entry + 1) else {
            emit(slice_ended);
            return Step::End;
        };
        if next.index == cur.index {
            self.count += 1;
            emit(looped);
        } else {
            self.count = 0;
            emit(slice_ended);
        }
        self.enter(self.entry + 1);
        Step::Next
    }

    /// Reads up to `live` frames into `input`, crossing loop and slice boundaries (their events
    /// at `t0` + offset), and zero-fills it up to `len` (at most its `stride`).
    pub(super) fn read(
        &mut self,
        live: usize,
        len: usize,
        t0: SampleTime,
        outbox: &mut Outbox,
    ) -> (usize, ReadOutcome, Lay) {
        let (ch, block) = (self.channels, self.stride);
        let mut got = 0;
        let lay = self.lay();
        self.spans_from(self.file_pos());
        let outcome = loop {
            if self
                .awaiting
                .is_some_and(|c| self.link().is_some_and(|l| l.resumed(c).is_some()))
            {
                self.hold_loop();
            }
            // Stale ring frames are skipped once none of them is faded out of.
            let fading = self.blend.is_some_and(|b| b.ring);
            if let Some(c) = self.awaiting
                && !fading
                && let Some(r) = self.link().and_then(|l| l.resumed(c))
            {
                // Every ring frame before the continuation is stale.
                self.skip = self.skip.max(r.saturating_sub(self.ring_pos));
                self.awaiting = None;
            }
            if self.awaiting.is_none()
                && let Some(d) = self.deferred.take()
            {
                if let Some(link) = self.link() {
                    link.request_cut(d.at, d.exit);
                }
                if d.passed {
                    self.awaiting = Some(d.at);
                }
            }
            // The exit buffer covers the wait.
            if self.awaiting.is_some() && self.exit.is_none() {
                // Without its producer the continuation will never come.
                let abandoned = self.start.as_ref().is_none_or(|s| s.source.is_abandoned());
                break if abandoned {
                    ReadOutcome::Ended(FinishReason::EndOfStream)
                } else {
                    ReadOutcome::Underrun
                };
            }
            let Some(src) = self.start.as_mut().map(|s| &mut s.source) else {
                break ReadOutcome::Ended(FinishReason::Stopped);
            };
            let mut avail = src.slots() / ch;
            if self.skip > 0 && !fading {
                let s = avail.min(usize::try_from(self.skip).unwrap_or(usize::MAX));
                if let Ok(chunk) = src.read_chunk(s * ch) {
                    chunk.commit_all();
                    self.skip -= s as u64;
                    self.ring_pos += s as u64;
                    avail -= s;
                }
            }
            if got == live {
                break ReadOutcome::Full;
            }
            if let Some((target, done)) = self.exit {
                let n = self.read_exit(target, done, got, live, block);
                self.fade_loop_out(got, n, block);
                got += n;
                self.pos += n as u64;
                self.left -= n as u64;
                match self.exit.as_mut() {
                    Some(e) if n > 0 => e.1 += n,
                    // Exhausted (or missing): the ring has the rest.
                    _ => (self.exit, self.blend) = (None, None),
                }
                if self.left == 0 {
                    match self.boundary(t0 + got as u64, outbox) {
                        Step::Next => self.span_at(got, self.file_pos()),
                        Step::End => break ReadOutcome::Ended(FinishReason::OutPoint),
                    }
                }
                continue;
            }
            let want = (live - got)
                .min(avail)
                .min(usize::try_from(self.left).unwrap_or(usize::MAX));
            if want > 0
                && let Ok(chunk) = src.read_chunk(want * ch)
            {
                let (a, b) = chunk.as_slices();
                deinterleave(a, b, ch, &mut self.input, block, got);
                chunk.commit_all();
                if self.blend.is_some_and(|b| !b.exit) {
                    self.fade_loop_out(got, want, block);
                }
                got += want;
                self.pos += want as u64;
                self.ring_pos += want as u64;
                self.left -= want as u64;
            }
            if self.left == 0 {
                match self.boundary(t0 + got as u64, outbox) {
                    Step::Next => self.span_at(got, self.file_pos()),
                    Step::End => break ReadOutcome::Ended(FinishReason::OutPoint),
                }
                continue;
            }
            if got == live {
                break ReadOutcome::Full;
            }
            // Check abandonment before re-reading slots, so frames pushed just before the
            // producer was dropped are never mistaken for end of stream.
            let Some(src) = self.start.as_ref().map(|s| &s.source) else {
                break ReadOutcome::Ended(FinishReason::Stopped);
            };
            break if src.is_abandoned() && src.slots() / ch == 0 {
                ReadOutcome::Ended(FinishReason::EndOfStream)
            } else {
                ReadOutcome::Underrun
            };
        };
        for c in 0..ch {
            if let Some(rest) = self.input.get_mut(c * block + got..c * block + len) {
                rest.fill(0.0);
            }
        }
        self.glide = self.glide.and_then(|g| {
            let done = g.done.saturating_add(got as u64);
            (done < g.len).then_some(Glide { done, ..g })
        });
        (got, outcome, lay)
    }

    /// Copies up to `live - got` frames (and at most the current play's `left`) of the exit
    /// buffer for entry `target`, from its frame `done`, into `input` (`block`: its stride) at
    /// frame `got`. Returns the
    /// frames copied; 0 when the buffer is exhausted.
    fn read_exit(
        &mut self,
        target: usize,
        done: usize,
        got: usize,
        live: usize,
        block: usize,
    ) -> usize {
        let ch = self.channels;
        let left = usize::try_from(self.left).unwrap_or(usize::MAX);
        let Voice { start, input, .. } = self;
        let Some(exit) = start
            .as_ref()
            .and_then(|s| s.link.as_deref())
            .and_then(|l| l.exit(target))
        else {
            return 0;
        };
        let n = exit.frames.saturating_sub(done).min(live - got).min(left);
        let Some(src) = exit.samples.get(done * ch..(done + n) * ch) else {
            return 0;
        };
        deinterleave(src, &[], ch, input, block, got);
        n
    }

    /// With no exit buffer to fade into, takes the loop going on out of the ring while the
    /// voice waits for the continuation (the disk stream has cut, so the frames are there),
    /// before the stale frames behind it are skipped ([`Blend`]).
    fn hold_loop(&mut self) {
        let ch = self.channels;
        let Voice {
            start,
            blend,
            ring_pos,
            ..
        } = self;
        let (Some(b), Some(start)) = (blend.as_mut(), start.as_mut()) else {
            return;
        };
        if b.exit || !b.ring {
            return;
        }
        let n = b
            .len
            .min(start.source.slots() / ch.max(1))
            .min(start.held.len() / ch.max(1));
        if let Ok(chunk) = start.source.read_chunk(n * ch) {
            let (x, y) = chunk.as_slices();
            for (h, s) in start.held.iter_mut().zip(x.iter().chain(y)) {
                *h = *s;
            }
            chunk.commit_all();
            *ring_pos += n as u64;
        }
        (b.ring, b.held, b.len) = (false, true, n);
        if n == 0 {
            *blend = None;
        }
    }

    /// Crossfades the `n` frames just read (from an exit buffer, or the ring's continuation),
    /// at frame `got` of `input`, from the loop they left, while that is to be done
    /// ([`Blend`]).
    fn fade_loop_out(&mut self, got: usize, n: usize, block: usize) {
        let ch = self.channels;
        let Voice {
            start,
            input,
            blend,
            ring_pos,
            ..
        } = self;
        let (Some(b), Some(start)) = (blend.as_mut(), start.as_mut()) else {
            return;
        };
        let want = n.min(b.len.saturating_sub(b.done));
        let (first, len) = (b.done, b.len);
        let mut mix = |j: usize, frames: &[f32]| {
            for (k, frame) in frames.chunks_exact(ch).enumerate() {
                let at = (first + j + k + 1) as f32 / (len + 1) as f32;
                let (new, old) = (at * std::f32::consts::FRAC_PI_2).sin_cos();
                for (c, x) in frame.iter().enumerate() {
                    if let Some(y) = input.get_mut(c * block + got + j + k) {
                        *y = *y * new + x * old;
                    }
                }
            }
        };
        let mut m = 0;
        if let Some((target, at)) = b.from {
            let exit = start.link.as_deref().and_then(|l| l.exit(target));
            let left = exit.map_or(0, |e| (e.samples.len() / ch.max(1)).saturating_sub(at));
            let n = left.min(want);
            if let Some(x) = exit.and_then(|e| e.samples.get(at * ch..(at + n) * ch)) {
                mix(0, x);
                m = n;
            }
            b.from = Some((target, at + m));
        } else if b.held {
            if let Some(x) = start.held.get(first * ch..(first + want) * ch) {
                mix(0, x);
                m = want;
            }
        } else if b.ring {
            let n = (want - m).min(start.source.slots() / ch);
            if let Ok(chunk) = start.source.read_chunk(n * ch) {
                // A ring of whole frames: each part holds whole frames too.
                let (x, y) = chunk.as_slices();
                mix(m, x);
                mix(m + x.len() / ch, y);
                chunk.commit_all();
                *ring_pos += n as u64;
                m += n;
            }
        }
        b.done += m;
        if m < want || b.done >= b.len {
            *blend = None;
        }
    }

    /// Multiplies the integrated fade envelope into `gain` for the `got` frames read from `pos0`
    /// (frames since the voice's start), which lie in the file as `spans[..nspans]` say.
    pub(super) fn apply_envelope(&mut self, gain: &mut [f32], pos0: u64, got: usize, lay: &Lay) {
        let (fin, fout, cross) = (self.fade_in, self.fade_out, self.crossfade);
        let cross_active = cross.frames > 0 && pos0 < cross.frames;
        // A glide still under way is applied even with no end now: it is what keeps the gain
        // from stepping where the end moved.
        let gliding = lay.glide.is_some_and(|g| g.done < g.len);
        let fades = (fin.frames > 0) || (fout.frames > 0 && (lay.end.is_some() || gliding));
        if !fades && !cross_active {
            return;
        }
        let n = got.min(gain.len());
        let Some(gain) = gain.get_mut(..n) else {
            return;
        };
        let env = self.envelope;
        let spans = self.spans.get(..self.nspans).unwrap_or_default();
        // Frame by frame this is `g *= env_in(f)`, `g *= crossfade(p)`, then `g *= env_out(f)`
        // (glided where an end moved); each is applied over the stretches it covers, in that
        // order, so the bits are the same.
        if fin.frames > 0 {
            for (k, s) in spans.iter().enumerate() {
                let j1 = spans.get(k + 1).map_or(n, |t| t.j).min(n);
                if let Some(part) = gain.get_mut(s.j.min(j1)..j1) {
                    apply_fade_in(&mut self.env_in, fin, &env, part, s.file, lay.first);
                }
            }
        }
        // The hand-over is on its own curve from the voice's first frame, whatever the fades'
        // shape and offsets: the voice it takes over from stops on the same ramp falling.
        if cross_active {
            let k = usize::try_from(cross.frames - pos0)
                .unwrap_or(usize::MAX)
                .min(n);
            if let Some(head) = gain.get_mut(..k) {
                let ramp = (0.0, 1.0, cross.frames, cross.curve);
                self.env_cross.apply_of(ramp, pos0, head, |g, v| *g *= v);
            }
        }
        if fout.frames == 0 {
            return;
        }
        // Frames a moved end still glides on, one by one; the rest by stretches.
        let glided = lay.glide.map_or(0, |g| {
            usize::try_from(g.len.saturating_sub(g.done))
                .unwrap_or(usize::MAX)
                .min(n)
        });
        if let Some(g) = lay.glide {
            let mut k = 0;
            for (j, x) in gain.iter_mut().take(glided).enumerate() {
                while spans.get(k + 1).is_some_and(|t| t.j <= j) {
                    k += 1;
                }
                let s = spans.get(k).copied().unwrap_or_default();
                let f = s.file.saturating_add(j.saturating_sub(s.j) as u64);
                let k = g.done.saturating_add(j as u64).saturating_add(1);
                *x *= g.level(&mut self.env_out, (fout, &env), f, k, lay.end);
            }
        }
        for (k, s) in spans.iter().enumerate() {
            let j0 = s.j.max(glided);
            let j1 = spans.get(k + 1).map_or(n, |t| t.j).min(n);
            if j0 >= j1 {
                continue;
            }
            let f0 = s.file.saturating_add((j0 - s.j) as u64);
            if let Some(part) = gain.get_mut(j0..j1) {
                apply_fade_out(&mut self.env_out, fout, &env, part, f0, lay.end);
            }
        }
    }

    /// The voice ends for good on sample `at`, whatever its effects still hold. One that was only
    /// ringing was reported finished before, so its tail's end is told instead.
    pub(super) fn finish(&mut self, at: SampleTime, reason: FinishReason, outbox: &mut Outbox) {
        self.paused = None;
        let ringing = self.ringing.take().is_some();
        let start = self.start.take();
        if !ringing && start.is_none() {
            return;
        }
        // Its last peaks are read once more under its own id (same epoch, now inactive).
        let meters = &outbox.shared.meters;
        meters.flush_voice(self.slot, self.epoch, &mut self.meter);
        meters.assign(self.slot, self.id, self.epoch, false);
        if ringing {
            // Before its effects go back: once freed they no longer count as held, and counted as
            // making way as well they would be free twice.
            outbox.shared.effects.quiet(self.slot, self.ring_cost);
            outbox.emit_effect(EffectEvent::TailEnded { voice: self.id, at });
        }
        self.fx.clear(outbox);
        if let Some(start) = start {
            outbox.give_back(start);
            outbox.emit(Event::VoiceFinished {
                voice: self.id,
                at,
                reason,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The envelope frame by frame: the reference the stretch-wise one must match bit for bit.
    fn envelope_per_frame(v: &mut Voice, gain: &mut [f32], pos0: u64, got: usize, lay: &Lay) {
        let (fin, fout, env, cross) = (v.fade_in, v.fade_out, v.envelope, v.crossfade);
        let spans: Vec<Span> = v.spans[..v.nspans].to_vec();
        for (j, g) in gain.iter_mut().take(got).enumerate() {
            let s = spans
                .iter()
                .rev()
                .find(|s| s.j <= j)
                .copied()
                .unwrap_or_default();
            let f = s.file + (j - s.j) as u64;
            if let Some(p) = in_pos(fin, &env, f, lay.first) {
                *g *= match &env.shape {
                    Some(shape) => shape.value(0.0, 1.0, p, fin.frames),
                    None => v.env_in.value_of(0.0, 1.0, fin.frames, fin.curve, p),
                };
            }
            let q = pos0 + j as u64;
            if cross.frames > 0 && q < cross.frames {
                *g *= v.env_cross.value_of(0.0, 1.0, cross.frames, cross.curve, q);
            }
            if fout.frames == 0 {
                continue;
            }
            let new = fade_out_at(&mut v.env_out, fout, &env, f, lay.end);
            *g *= match lay.glide {
                Some(gl) if gl.done + (j as u64) < gl.len => {
                    let old = match gl.from {
                        GlideFrom::End(e) => fade_out_at(&mut v.env_out, fout, &env, f, e),
                        GlideFrom::Level(l) => l,
                    };
                    let w = (gl.done + j as u64 + 1) as f32 / gl.len as f32;
                    old + (new - old) * w.min(1.0)
                }
                _ => new,
            };
        }
    }

    const CURVES: [Curve; 5] = [
        Curve::Linear,
        Curve::EqualPower,
        Curve::SCurve,
        Curve::Logarithmic,
        Curve::Exponential,
    ];

    /// A cue's own fade shape: a custom rising side and a linear falling one, each with a point.
    fn own_shape() -> FadeShape {
        use crate::fade_shape::{ShapeDomain, ShapeKind, ShapeSide};
        let up = ShapeSide::new(ShapeKind::Custom, 1.0, &[0.0, 0.3, 1.0], &[0.0, 0.8, 1.0]);
        let down = ShapeSide::new(ShapeKind::Linear, 1.0, &[0.0, 0.6, 1.0], &[1.0, 0.2, 0.0]);
        match (up, down) {
            (Some(up), Some(down)) => FadeShape::new(ShapeDomain::Linear, -60.0, up, down),
            _ => panic!("bad sides"),
        }
    }

    /// A glide still under way where the voice now has no end glides on from the old end's
    /// fade to full level, frame by frame (it was skipped, so the gain stepped to full at once).
    #[test]
    fn a_glide_to_no_end_goes_on_from_the_old_ends_level() {
        let mut v = Voice::new(0, 2, 2, 256, 16);
        v.fade_out = Fade::new(1, Curve::Linear);
        v.spans_from(20);
        let lay = Lay {
            first: 0,
            end: None,
            glide: Some(Glide {
                from: GlideFrom::End(Some(0)),
                done: 0,
                len: 2,
            }),
        };
        let mut gain = [0.5f32; 2];
        v.apply_envelope(&mut gain, 0, 2, &lay);
        // By the old end the fade is over (0); half way to full level, then full.
        assert_eq!(gain, [0.25, 0.5]);
    }

    /// The fades are a function of the file frame: the fade-in rises from the table's first
    /// frame (`in_before` along there), the fade-out falls to exactly 0 on the frame before the
    /// end (`out_after` short of that), and a frame before the fade-in's start is at full level.
    #[test]
    fn the_fades_follow_the_file_frame() {
        let fin = Fade::new(100, Curve::Linear);
        let fout = Fade::new(100, Curve::Linear);
        let env = FadeEnvelope::default();
        assert_eq!(in_pos(fin, &env, 1_000, 1_000), Some(0));
        assert_eq!(in_pos(fin, &env, 1_050, 1_000), Some(50));
        assert_eq!(in_pos(fin, &env, 1_100, 1_000), None);
        assert_eq!(in_pos(fin, &env, 900, 1_000), None);
        let along = FadeEnvelope {
            in_before: 30,
            out_after: 40,
            ..env
        };
        assert_eq!(in_pos(fin, &along, 1_000, 1_000), Some(30));
        assert_eq!(out_pos(fout, &env, 1_898, Some(2_000)), None);
        assert_eq!(out_pos(fout, &env, 1_899, Some(2_000)), Some(0));
        assert_eq!(out_pos(fout, &env, 1_900, Some(2_000)), Some(1));
        assert_eq!(out_pos(fout, &env, 1_999, Some(2_000)), Some(100));
        assert_eq!(out_pos(fout, &along, 1_999, Some(2_000)), Some(60));
        assert_eq!(out_pos(fout, &env, 1_999, None), None);
        assert_eq!(out_pos(Fade::NONE, &env, 1_999, Some(2_000)), None);
        let mut ramp = CurveRamp::new(1.0, 0.0, 0, Curve::Linear);
        assert_eq!(fade_out_at(&mut ramp, fout, &env, 1_999, Some(2_000)), 0.0);
        assert_eq!(fade_out_at(&mut ramp, fout, &env, 1_949, Some(2_000)), 0.5);
        assert_eq!(fade_out_at(&mut ramp, fout, &env, 10, Some(2_000)), 1.0);
    }

    proptest::proptest! {
        /// Fade-in, fade-out and a moved end's glide, over stretches anywhere in the file (a
        /// slice seam, a loop's next pass, a devamp's jump), on a curve or the cue's own shape,
        /// kept to the voice's ends or to the file, under a hand-over crossfade: the stretch-wise
        /// envelope gives the per-frame one's bits.
        #[test]
        fn envelope_by_stretches_matches_the_per_frame_reference(
            shaped in proptest::bool::ANY,
            (in_before, out_after, cross) in (0u64..400, 0u64..400, 0u64..300),
            fin in 0u64..300,
            fout in 0u64..300,
            curves in (0usize..5, 0usize..5),
            pos0 in 0u64..400,
            got in 0usize..=256,
            first in 0u64..300,
            end in proptest::option::of(0u64..900),
            spans in proptest::collection::vec((1usize..120, 0u64..900), 0..4),
            start in 0u64..900,
            glide in proptest::option::of((
                proptest::option::of(0u64..900),
                proptest::option::of(0.0f32..=1.0),
                0u64..16,
                1u64..16,
            )),
            reps in 1usize..4,
        ) {
            let lay = Lay {
                first,
                end,
                glide: glide.map(|(end, level, done, len)| Glide {
                    from: level.map_or(GlideFrom::End(end), GlideFrom::Level),
                    done,
                    len,
                }),
            };
            let (mut a, mut b) = (Voice::new(0, 2, 2, 256, 16), Voice::new(0, 2, 2, 256, 16));
            for v in [&mut a, &mut b] {
                v.fade_in = Fade::new(fin, CURVES[curves.0]);
                v.fade_out = Fade::new(fout, CURVES[curves.1]);
                v.envelope = FadeEnvelope {
                    shape: shaped.then(own_shape),
                    in_before,
                    out_after,
                };
                v.crossfade = Fade::new(cross, Curve::Linear);
                v.spans_from(start);
                let mut j = 0;
                for &(len, file) in &spans {
                    j += len;
                    v.span_at(j, file);
                }
            }
            // Repeated calls reuse (or replace) the evaluators' state.
            for k in 0..reps {
                let mut ga: Vec<f32> = (0..256).map(|j| 0.5 + j as f32 * 1e-3).collect();
                let mut gb = ga.clone();
                let p = pos0 + (k * got) as u64;
                a.apply_envelope(&mut ga, p, got, &lay);
                envelope_per_frame(&mut b, &mut gb, p, got, &lay);
                let bits = |g: &[f32]| g.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
                proptest::prop_assert_eq!(bits(&ga), bits(&gb));
            }
        }
    }
}
