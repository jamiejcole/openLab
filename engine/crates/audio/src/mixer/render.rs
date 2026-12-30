// SPDX-License-Identifier: GPL-3.0-or-later

//! Rendering a segment: voices into patch buses, patch matrices into device outputs, then the
//! master.

use std::sync::atomic::Ordering;

use crate::gain::{Curve, Param, Shapes};
use crate::meter::track_all;

use super::commands::ramp_voice;
use super::inserts::Sound;
use super::outputs::{Room, Shut, has_row};
use super::voice::{Hush, Lay, Move, Paused, ReadOutcome, Target, Voice};
use super::{
    AnyCommand, Event, FinishReason, Mixer, Outbox, Patch, SLIP_EVERY, SampleTime, Scratch, Stage,
};

impl Mixer {
    /// Renders frames `a..a + len` of the chunk: voices → patch buses → patch matrices →
    /// master. Each voice takes its ramps of [`Mixer::take_ramps`] on the way.
    pub(super) fn render(&mut self, out: &mut [f32], a: usize, len: usize) {
        let t0 = self.now + a as u64;
        let (block, outs) = (self.block, self.outputs);
        let Mixer {
            voices,
            outbox,
            patches,
            out_health,
            master,
            master_health,
            dev,
            move_bus,
            out_peak,
            scratch,
            stage,
            split_dev,
            output_fx,
            dezip,
            ramps,
            #[cfg(test)]
            panic_voice,
            #[cfg(test)]
            panic_apply,
            ..
        } = self;

        for p in patches.iter_mut() {
            (p.live, p.chain_rows) = (false, None);
        }
        for (i, v) in voices.iter_mut().enumerate().filter(|(_, v)| v.is_active()) {
            stage.enter(Stage::Voice(i));
            #[cfg(test)]
            if *panic_voice == Some(v.id) {
                panic!("injected voice fault");
            }
            v.shut = Shut::default();
            for k in [Some(v.patch), v.moving.map(|m| m.from)] {
                if let Some(p) = k.and_then(|k| patches.get_mut(k)) {
                    v.shut = v.shut.and(p.shut_to(v, output_fx));
                }
            }
            let mut at = 0;
            loop {
                // In parts that end where a ramp of its gains is due.
                let due = ramps.last().and_then(|r| r.due(i));
                let end = due.map_or(len, |due| (due.saturating_sub(t0) as usize).min(len));
                if v.is_active() && end > at {
                    let (part, t) = (
                        Part {
                            at,
                            len: end - at,
                            of: len,
                        },
                        t0 + at as u64,
                    );
                    render_one(v, part, t, block, patches, move_bus, scratch, outbox);
                }
                at = end;
                let Some(ramp) = due.and_then(|_| ramps.pop()) else {
                    break;
                };
                let cmd = ramp.kind();
                stage.now = Stage::of(&cmd);
                let AnyCommand::Mixer(cmd) = cmd else {
                    continue;
                };
                #[cfg(test)]
                if panic_apply.is_some_and(|f| f(&cmd)) {
                    panic!("injected command fault");
                }
                ramp_voice(Some(&mut *v), cmd, *dezip, &mut scratch.shapes, outbox);
                stage.enter(Stage::Voice(i));
            }
        }
        stage.enter(Stage::Idle);

        let Scratch {
            tmp,
            og,
            twin,
            shapes,
            master: mb,
            ..
        } = scratch;
        let Some(tmp) = tmp.get_mut(..len) else {
            return;
        };
        clear(dev, block, len);
        // A disabled patch is not mixed: its voices play on into a bus nobody hears.
        for (k, p) in patches
            .iter_mut()
            .enumerate()
            .filter(|(_, p)| !p.health.disabled)
        {
            stage.enter(Stage::Patch(k));
            let dressed = p.is_dressed();
            if dressed {
                let room = Room {
                    twin: &mut *twin,
                    gain: &mut *og,
                    shapes: &mut *shapes,
                };
                p.run_chains(None, output_fx, block, len, t0, *dezip, room, outbox);
            }
            // Rows no voice wrote to in this segment are not mixed (their bus is stale), but a
            // ramp in them still moves on.
            let mixed = if p.live { p.rows } else { 0 };
            let was_dirty = std::mem::take(&mut p.dirty);
            if was_dirty && p.dirty_rows > mixed {
                let rest = p
                    .gains
                    .get_mut(mixed * outs..p.dirty_rows * outs)
                    .unwrap_or_default();
                for g in rest.iter_mut().filter(|g| g.is_ramping()) {
                    g.advance(len);
                    p.dirty |= g.is_ramping();
                }
            }
            let sounds = p.live || (dressed && p.rings_on_device(output_fx));
            if !p.live && !p.dirty {
                p.dirty_rows = 0;
            }
            if !sounds {
                p.advance_post(len);
                continue;
            }
            if dressed {
                clear(split_dev, block, len);
            }
            for (pk, bo) in p.peak.iter_mut().zip(p.bus.chunks_exact(block)).take(mixed) {
                track_all(pk, bo.get(..len).unwrap_or_default());
            }
            p.peak_rows = p.peak_rows.max(mixed);
            let columns = dev
                .chunks_exact_mut(block)
                .zip(split_dev.chunks_exact_mut(block));
            for (d, (dv, own)) in columns.enumerate() {
                let dv = if dressed && p.is_split(d) { own } else { dv };
                for (o, bo) in p.bus.chunks_exact(block).enumerate().take(mixed) {
                    let Some(g) = p.gains.get_mut(o * outs + d) else {
                        continue;
                    };
                    if g.is_silent() {
                        continue;
                    }
                    if let Some(g) = g.steady() {
                        dv.iter_mut()
                            .zip(bo)
                            .take(len)
                            .for_each(|(y, x)| *y += x * g);
                        continue;
                    }
                    g.fill_own(tmp, shapes, &p.fade_shapes);
                    p.dirty |= g.is_ramping();
                    for ((y, x), g) in dv.iter_mut().zip(bo).zip(tmp.iter()) {
                        *y += x * g;
                    }
                }
            }
            if !p.dirty {
                p.dirty_rows = 0;
            }
            if dressed {
                let room = Room {
                    twin: &mut *twin,
                    gain: &mut *og,
                    shapes: &mut *shapes,
                };
                let device = Some(&mut **split_dev);
                p.run_chains(device, output_fx, block, len, t0, *dezip, room, outbox);
                p.mix_split(split_dev, dev, block, tmp, shapes);
            }
        }

        let Some(mb) = mb.get_mut(..len) else {
            return;
        };
        if master_health.disabled {
            mb.fill(1.0);
        } else {
            stage.enter(Stage::Master);
            master.fill(mb, shapes);
        }
        for (o, ((dv, pk), h)) in dev
            .chunks_exact_mut(block)
            .zip(out_peak.iter_mut())
            .zip(out_health.iter())
            .enumerate()
        {
            let Some(dv) = dv.get_mut(..len) else {
                continue;
            };
            if h.disabled {
                dv.fill(0.0);
                continue;
            }
            stage.enter(Stage::Output(o));
            dv.iter_mut().zip(mb.iter()).for_each(|(y, m)| *y *= m);
            track_all(pk, dv);
        }
        stage.enter(Stage::Idle);

        for (f, frame) in out.chunks_exact_mut(outs).skip(a).take(len).enumerate() {
            for (d, s) in frame.iter_mut().enumerate() {
                *s = dev.get(d * block + f).copied().unwrap_or(0.0);
            }
        }
    }
}

/// Frames `at..at + len` of a segment `of` frames long.
#[derive(Clone, Copy)]
pub(super) struct Part {
    at: usize,
    len: usize,
    of: usize,
}

impl Part {
    pub(super) fn whole(len: usize) -> Self {
        Part {
            at: 0,
            len,
            of: len,
        }
    }
}

/// Renders a part of a segment of one active voice, from sample `t0` on, into its patch's bus (both
/// patches of a move), and notes that it has played it.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_one(
    v: &mut Voice,
    part: Part,
    t0: SampleTime,
    block: usize,
    patches: &mut [Patch],
    move_bus: &mut [f32],
    s: &mut Scratch,
    outbox: &mut Outbox,
) {
    let len = part.len;
    if v.silent() {
        // A paused voice past its declick tails and its echoes contributes nothing; a move it was
        // making is over, there is nothing left to crossfade.
        v.drain_live(len);
        if v.moving.is_some() {
            v.advance_move(usize::MAX);
            let (voice, moves) = (v.id, v.moves);
            outbox.emit(Event::MoveEnded {
                voice,
                at: t0,
                moves,
            });
        }
    } else if let Some(m) = v.moving {
        render_moving(v, m, part, t0, block, patches, move_bus, s, outbox);
    } else if let Some(p) = patches.get_mut(v.patch) {
        p.reach(v.width, block, part.of);
        let bus = p.bus.get_mut(part.at..).unwrap_or_default();
        if v.paused.is_some() {
            render_tail(v, len, t0, block, bus, s, outbox);
        } else {
            render_voice(v, len, t0, block, bus, s, outbox);
        }
    }
    // Last: a voice whose render faulted has not played these frames.
    v.upto = t0.saturating_add(len as u64);
}

/// Renders a moving voice ([`Move`]) into `move_bus`, then shares it out: `1 - g` of it to the
/// patch it leaves, `g` to the one it moves to.
#[allow(clippy::too_many_arguments)]
fn render_moving(
    v: &mut Voice,
    m: Move,
    part: Part,
    t0: SampleTime,
    block: usize,
    patches: &mut [Patch],
    move_bus: &mut [f32],
    s: &mut Scratch,
    outbox: &mut Outbox,
) {
    let (width, len) = (v.width, part.len);
    if let Some(b) = move_bus.get_mut(..width * block) {
        clear(b, block, len);
    }
    let tail = if v.paused.is_some() {
        Some(render_tail(v, len, t0, block, move_bus, s, outbox))
    } else {
        render_voice(v, len, t0, block, move_bus, s, outbox);
        None
    };
    for (k, leaving) in [(m.from, true), (v.patch, false)] {
        let Some(p) = patches.get_mut(k) else {
            continue;
        };
        p.reach(width, block, part.of);
        for (bo, vo) in p
            .bus
            .chunks_exact_mut(block)
            .zip(move_bus.chunks_exact(block))
            .take(width)
        {
            let bo = bo.iter_mut().skip(part.at);
            for (j, (y, x)) in bo.zip(vo).take(len).enumerate() {
                let g = m.gain(j);
                *y += x * if leaving { 1.0 - g } else { g };
            }
        }
    }
    // A paused voice whose last tail ended in this segment has nothing left to crossfade: the
    // move is over on that sample, wherever the segment ends.
    let played = match tail {
        Some(sounded) if v.silent() => {
            v.advance_move(usize::MAX);
            sounded
        }
        _ => {
            v.advance_move(len);
            len
        }
    };
    // A voice that ended meanwhile was reported finished instead.
    if v.moving.is_none() && v.is_active() {
        let at = t0.saturating_add(played as u64);
        let (voice, moves) = (v.id, v.moves);
        outbox.emit(Event::MoveEnded { voice, at, moves });
    }
}

fn render_voice(
    v: &mut Voice,
    len: usize,
    t0: SampleTime,
    block: usize,
    bus: &mut [f32],
    s: &mut Scratch,
    outbox: &mut Outbox,
) {
    // Nothing after a stop fade ends is read, played or counted as underrun.
    let ends = [v.stop_end, v.release_end];
    let live = ends.into_iter().flatten().fold(len, |live, e| {
        usize::try_from(e.saturating_sub(t0))
            .unwrap_or(len)
            .min(live)
    });
    let pos0 = v.pos;
    // A slipping voice reads a few frames more (or less) than it plays here and spreads what it
    // read over the segment; the guard leaves the read full and within one play, so nothing
    // else in it (events, underruns, the end) moves.
    let k = v.slip_now(live, len);
    let ask = live.saturating_add_signed(isize::try_from(k).unwrap_or(0));
    let (mut got, outcome, rem) = if v.ringing.is_some() {
        v.input.chunks_mut(v.stride).take(v.channels).for_each(|c| {
            c.get_mut(..len).unwrap_or_default().fill(0.0);
        });
        (0, ReadOutcome::Full, Lay::default())
    } else {
        v.read(ask, ask.max(len), t0, outbox)
    };
    v.slip_gap = v.slip_gap.min(SLIP_EVERY).saturating_add(len as u64);
    if k != 0 && got == ask {
        v.stretch(ask, len);
        v.slip -= k;
        v.slip_gap = (v.slip_gap).saturating_sub(k.unsigned_abs().saturating_mul(SLIP_EVERY));
        got = len;
    }
    // The voice has moved on: a fault from here on must not make it play these frames again.
    v.upto = t0.saturating_add(len as u64);
    let (Some(vg), Some(og), Some(tmp), Some(acc)) = (
        s.vgain.get_mut(..len),
        s.og.get_mut(..len),
        s.tmp.get_mut(..len),
        s.acc.get_mut(..len),
    ) else {
        return;
    };

    // Voice gain: master × duck × a playlist's rise and fall × stop fade × integrated fade envelope.
    // Multiplying by an exact 1.0 is an identity, so skipping it keeps output independent of block
    // segmentation, and a voice nothing ducks or blends pays nothing for those stages.
    let shapes = &mut s.shapes;
    v.master.fill_own(vg, shapes, &v.fade_shapes);
    if v.duck.is_ramping() || v.duck.current() != 1.0 {
        v.duck.fill(tmp);
        // A boost stops at the cap (but never takes the voice below its own master), so a
        // master raised while a boost comes down cannot overshoot the workspace maximum. The
        // cap moves over the de-zipper like any gain, so a lowered maximum is no step; `og` is
        // free until the outputs are mixed below.
        if v.duck_cap.is_ramping() {
            v.duck_cap.fill(og, shapes);
        } else {
            og.fill(v.duck_cap.current());
        }
        for ((g, d), cap) in vg.iter_mut().zip(tmp.iter()).zip(og.iter()) {
            let m = *g;
            *g = m * d;
            if *d > 1.0 {
                *g = g.min(cap.max(m));
            }
        }
    } else if v.duck_cap.is_ramping() {
        v.duck_cap.advance(len);
    }
    v.blend_in_playlist(vg, tmp, shapes);
    if v.stop.is_ramping() || v.stop.current() != 1.0 {
        v.stop.fill(tmp, shapes);
        vg.iter_mut().zip(tmp.iter()).for_each(|(g, t)| *g *= t);
    }
    if !is_unity(&v.trim) {
        v.trim.fill(tmp, shapes);
        vg.iter_mut().zip(tmp.iter()).for_each(|(g, t)| *g *= t);
    }
    // The declick acts on the input, so the tails it crossfades with share the voice's gains.
    let stride = v.stride;
    if v.waits > 0 || v.declick.is_ramping() || v.declick.current() != 1.0 {
        // Its effects are awaited: silence up to the sample the wait is over on.
        let quiet = usize::try_from(v.waits).unwrap_or(len).min(len);
        let (still, moving) = tmp.split_at_mut(quiet);
        still.fill(0.0);
        if quiet > 0 {
            v.waits -= quiet as u64;
            if v.waits == 0 {
                v.declick.ramp_to(1.0, v.dezip, Curve::Linear);
            }
        }
        v.declick.fill(moving, shapes);
        for inp in v.input.chunks_mut(stride).take(v.channels) {
            inp.iter_mut().zip(tmp.iter()).for_each(|(x, d)| *x *= d);
        }
    }
    // Where in this segment the voice's sound is over, by its own end or a release.
    let released = v
        .release_end
        .filter(|&e| e <= t0.saturating_add(len as u64))
        .map(|e| (e, FinishReason::Stopped));
    let own_end = match outcome {
        ReadOutcome::Ended(r) => Some((t0 + got as u64, r)),
        _ => None,
    };
    let mut end = match (own_end, released) {
        (Some(own), Some(rel)) if rel.0 < own.0 => Some(rel),
        (own, rel) => own.or(rel),
    };
    let wet = v.fx.active();
    // Effects take the place of the envelope below: they get the sound with its fades on it.
    // A voice whose effects went while it rang has its last declick tails left.
    let left = v.xlen.saturating_sub(v.xdone);
    let mut over = v.ringing.map(|_| left).filter(|&j| j <= len);
    if wet {
        let from = end.map(|(at, _)| usize::try_from(at.saturating_sub(t0)).unwrap_or(len));
        let from = if v.ringing.is_some() { Some(0) } else { from };
        og.fill(1.0);
        v.apply_envelope(og, pos0, got, &rem);
        for inp in v.input.chunks_mut(stride).take(v.channels) {
            inp.iter_mut().zip(og.iter()).for_each(|(x, e)| *x *= e);
        }
        over = run_effects(v, len, t0, from, og, &mut s.twin, shapes, outbox);
    } else if v.release.is_ramping() || v.release.current() != 1.0 {
        v.release.fill(tmp, shapes);
        vg.iter_mut().zip(tmp.iter()).for_each(|(g, t)| *g *= t);
    }
    // On the samples a kept tail still sounds on, the voice's envelope goes on its input and not
    // on the gain the tail shares: the tail has its own, of the frames it plays.
    let xn = if wet {
        0
    } else {
        v.xlen.saturating_sub(v.xdone).min(len)
    };
    let kept = match (og.get_mut(..xn), tmp.get_mut(..xn), vg.get(..xn)) {
        (Some(env), Some(plain), Some(g)) if xn > 0 => {
            env.fill(1.0);
            v.apply_envelope(env, pos0, got, &rem);
            plain.copy_from_slice(g);
            Some((env, plain))
        }
        _ => None,
    };
    if !wet {
        v.apply_envelope(vg, pos0, got, &rem);
    }
    if let Some((env, plain)) = kept {
        vg.iter_mut().zip(plain.iter()).for_each(|(g, p)| *g = *p);
        let Voice {
            input,
            xbuf,
            xstride,
            xdone,
            channels,
            ..
        } = v;
        let tails = xbuf
            .chunks(*xstride)
            .map(|b| b.get(*xdone..).unwrap_or_default());
        for (inp, tail) in input.chunks_mut(stride).zip(tails).take(*channels) {
            for ((x, e), t) in inp.iter_mut().zip(env.iter()).zip(tail) {
                *x = *x * e + t;
            }
        }
        *xdone += xn;
    }
    // Each channel's input level, before the crosspoints (kept tails included: they share the
    // gains that move).
    let Voice {
        input,
        in_gain,
        channels,
        fade_shapes,
        ..
    } = v;
    for (inp, p) in input
        .chunks_mut(stride)
        .zip(in_gain.iter_mut())
        .take(*channels)
    {
        if is_unity(p) {
            continue;
        }
        if let Some(g) = p.steady() {
            inp.iter_mut().take(len).for_each(|x| *x *= g);
        } else {
            // A Fade cue may move an input level on the voice's own curve.
            p.fill_own(tmp, shapes, fade_shapes);
            inp.iter_mut().zip(tmp.iter()).for_each(|(x, g)| *x *= g);
        }
    }

    let Voice {
        cue_out,
        out_trim,
        xp,
        input,
        channels,
        meter,
        width,
        fade_shapes,
        shut,
        ..
    } = v;
    let shut = *shut;
    let own = &**fade_shapes;
    let (outs, ch) = (cue_out.len(), *channels);
    for ((o, co), tr) in cue_out
        .iter_mut()
        .enumerate()
        .zip(out_trim.iter_mut())
        .take(*width)
    {
        let audible = (0..ch).any(|i| xp.get(i * outs + o).is_some_and(|p| !p.is_silent()));
        if !audible || co.is_silent() || tr.is_silent() || has_row(shut.closed, o) {
            co.advance(len);
            tr.advance(len);
            xp.iter_mut()
                .skip(o)
                .step_by(outs)
                .take(ch)
                .for_each(|p| p.advance(len));
            continue;
        }
        // A steady gain is the value `fill` would write to every frame: the same products.
        match co.steady() {
            Some(c) => og.iter_mut().zip(vg.iter()).for_each(|(g, v)| *g = c * v),
            None => {
                co.fill_own(og, shapes, own);
                og.iter_mut().zip(vg.iter()).for_each(|(g, v)| *g *= v);
            }
        }
        // The output's trim comes after its level; `tmp` is free until the crosspoints.
        if !is_unity(tr) {
            match tr.steady() {
                Some(t) => og.iter_mut().for_each(|g| *g *= t),
                None => {
                    tr.fill(tmp, shapes);
                    og.iter_mut().zip(tmp.iter()).for_each(|(g, t)| *g *= t);
                }
            }
        }
        if shut.leaves(o) {
            shut.fade(og, t0);
        }
        let Some(bo) = bus.get_mut(o * block..o * block + len) else {
            continue;
        };
        let inputs = input.chunks(stride).take(ch);
        mix_output(bo, acc, tmp, inputs, og, meter.get_mut(o), |i, tmp| {
            let Some(p) = xp.get_mut(i * outs + o).filter(|p| !p.is_silent()) else {
                return XGain::Skip;
            };
            match p.steady() {
                Some(g) => XGain::Steady(g),
                None => {
                    p.fill_own(tmp, shapes, own);
                    XGain::Frames
                }
            }
        });
        #[cfg(test)]
        {
            s.metered += acc.len() as u64;
        }
    }
    (v.fresh, v.fresh_fx, v.hushed) = (false, false, false);

    match outcome {
        ReadOutcome::Ended(_) => {}
        ReadOutcome::Underrun => {
            // A live voice's ring runs dry when its input delivers too little: not the disk.
            let count = if v.is_live() {
                &outbox.shared.live_underrun_frames
            } else {
                &outbox.shared.underrun_frames
            };
            count.fetch_add((live - got) as u64, Ordering::Relaxed);
            v.missed = v.missed.saturating_add((live - got) as u64);
            if !v.underrunning {
                v.underrunning = true;
                outbox.emit(Event::Underrun {
                    voice: v.id,
                    at: t0 + got as u64,
                });
            }
        }
        ReadOutcome::Full => {
            // What the voice missed is told until the queue takes it, with what it missed
            // since: a picture that follows this voice is put back by this count, and one
            // lost with a full queue would leave it ahead of the sound for the rest of the run.
            if v.missed > 0 {
                let end = Event::UnderrunEnded {
                    voice: v.id,
                    at: t0,
                    frames: v.missed,
                };
                if outbox.try_emit(end, v.underrunning) {
                    v.missed = 0;
                }
            }
            v.underrunning = false;
        }
    }
    let stop = v.stop_end.filter(|&e| e < t0 + len as u64);
    if wet
        && let Some((at, reason)) = end
        && stop.is_none_or(|e| at <= e)
        // Not where the last of its effects went before the sound did.
        && over.is_none_or(|j| t0 + j as u64 > at)
    {
        // The sound is over and its effects ring on.
        v.ring(at, reason, outbox);
        end = None;
    }
    if v.ringing.is_some() {
        end = over.map(|j| (t0 + j as u64, FinishReason::Stopped));
    }
    if let Some(e) = stop
        && end.is_none_or(|(at, _)| e < at)
    {
        end = Some((e, FinishReason::Stopped));
    }
    if let Some((at, reason)) = end {
        v.finish(at, reason, outbox);
    }
}

/// Runs `len` frames of a voice's input, its fades and declicks on it, through its effects, the
/// declick tails that earlier resumes cut short added to it. From frame `end` on the voice itself
/// brings nothing more. Returns the frame from which nothing rings any more, if there is one.
/// `gain` is scratch.
#[allow(clippy::too_many_arguments)]
fn run_effects(
    v: &mut Voice,
    len: usize,
    t0: SampleTime,
    end: Option<usize>,
    gain: &mut [f32],
    twin: &mut [f32],
    shapes: &mut Shapes,
    outbox: &mut Outbox,
) -> Option<usize> {
    let left = v.xlen.saturating_sub(v.xdone);
    let xn = left.min(len);
    let (stride, dezip, channels) = (v.stride, v.dezip, v.channels);
    for (inp, tail) in v
        .input
        .chunks_mut(stride)
        .zip(v.xbuf.chunks(v.xstride))
        .take(channels)
    {
        let tail = tail.get(v.xdone..v.xdone + xn).unwrap_or_default();
        inp.iter_mut().zip(tail).for_each(|(x, t)| *x += t);
    }
    v.xdone += xn;
    if v.release.is_ramping() || v.release.current() != 1.0 {
        // Frozen in a pause, like every gain.
        if v.paused.is_some() {
            gain.fill(v.release.current());
        } else {
            v.release.fill(gain, shapes);
        }
        for inp in v.input.chunks_mut(stride).take(channels) {
            inp.iter_mut().zip(gain.iter()).for_each(|(x, g)| *x *= g);
        }
    }
    let sound = Sound {
        planar: &mut v.input,
        stride,
        channels,
        twin,
        gain,
        shapes,
    };
    // The tails go in to their end first.
    let end = end.filter(|_| xn == left).map(|e| e.max(xn));
    let (over, faulted) = v.fx.run(sound, len, end, dezip, outbox);
    if faulted {
        outbox.effects_faulted(v.id, t0);
    }
    over
}

/// Renders the declick fade-out of a paused voice: the frames after its pause point, peeked
/// without consuming them, at the gains it had when it paused (none of them advance), times the
/// falling declick ramp and the integrated fade envelope those frames would have had; and what
/// is left of the tails earlier resumes cut short. A voice stopped meanwhile ends with the last
/// of them. Returns the frames of this segment a tail sounded on.
fn render_tail(
    v: &mut Voice,
    len: usize,
    t0: SampleTime,
    block: usize,
    bus: &mut [f32],
    s: &mut Scratch,
    outbox: &mut Outbox,
) -> usize {
    let Some(p) = v.paused else { return 0 };
    if v.tail_over() {
        // Only its effects still sound.
        v.drain_live(len);
    }
    let n = usize::try_from(p.len.saturating_sub(p.done))
        .unwrap_or(usize::MAX)
        .min(len);
    let got = v.peek(p.done, n, Target::Input(v.stride));
    let (m, d) = (
        v.master.current_own(&mut s.shapes, &v.fade_shapes),
        v.duck.current(),
    );
    let ducked = if d > 1.0 {
        (m * d).min(v.duck_cap.current().max(m))
    } else {
        m * d
    };
    // A hush falls on while the voice is paused; every other gain stands still.
    let falls = v.hush == Hush::All && v.stop.is_ramping();
    let stop = if falls { 1.0 } else { v.stop.current() };
    let g = ducked * v.playlist_now(&mut s.shapes) * stop * v.trim.current();
    if v.fx.active() {
        return render_echoes(v, p, n, got, len, t0, g, block, bus, s, outbox);
    }
    let g = g * v.release.current();
    if falls && let Some(fall) = s.og.get_mut(..len) {
        v.stop.fill(fall, &mut s.shapes);
    }
    let fall = |vg: &mut [f32], og: &[f32]| {
        if falls {
            vg.iter_mut().zip(og).for_each(|(g, f)| *g *= f);
        }
    };
    if let Some(vg) = s.vgain.get_mut(..n) {
        v.tail_gain(p, p.done, got, g * v.declick.current(), vg);
        fall(vg, &s.og);
        mix_frozen(v, false, got, n, t0, block, bus, s);
    }
    // The kept tails carry their own declick and envelope.
    let xn = v.xlen.saturating_sub(v.xdone).min(len);
    if xn > 0
        && let Some(vg) = s.vgain.get_mut(..xn)
    {
        vg.fill(g);
        fall(vg, &s.og);
        mix_frozen(v, true, xn, xn, t0, block, bus, s);
    }
    v.xdone += xn;
    if let Some(p) = v.paused.as_mut() {
        p.done += n as u64;
    }
    let sounded = n.max(xn);
    if p.stopped && v.tail_over() {
        let at = t0.saturating_add(sounded as u64);
        v.finish(at, FinishReason::Stopped, outbox);
    }
    sounded
}

/// [`render_tail`] of a voice with effects, `got` of whose next `n` frames are in its input: they go
/// through the effects with their declick on them, and what the effects hold dies away at the gains
/// the voice paused with (`g`: the whole voice's).
#[allow(clippy::too_many_arguments)]
fn render_echoes(
    v: &mut Voice,
    p: Paused,
    n: usize,
    got: usize,
    len: usize,
    t0: SampleTime,
    g: f32,
    block: usize,
    bus: &mut [f32],
    s: &mut Scratch,
    outbox: &mut Outbox,
) -> usize {
    let stride = v.stride;
    let Some(gain) = s.og.get_mut(..len) else {
        return len;
    };
    gain.fill(0.0);
    let scale = v.declick.current();
    if let Some(gain) = gain.get_mut(..n).filter(|g| !g.is_empty()) {
        v.tail_gain(p, p.done, got, scale, gain);
    }
    for inp in v.input.chunks_mut(stride).take(v.channels) {
        // Past `n` the input is stale and the gain 0; a product with a stale NaN is one too.
        for (j, (x, g)) in inp.iter_mut().zip(gain.iter()).enumerate() {
            *x = if j < got { *x * g } else { 0.0 };
        }
    }
    if let Some(p) = v.paused.as_mut() {
        p.done += n as u64;
    }
    let end = (p.done + n as u64 >= p.len).then_some(n);
    let over = run_effects(v, len, t0, end, gain, &mut s.twin, &mut s.shapes, outbox);
    v.fx.idle = over.is_some();
    if let Some(vg) = s.vgain.get_mut(..len) {
        // As in `render_tail`: `g` leaves out a gain that falls.
        if v.hush == Hush::All && v.stop.is_ramping() {
            v.stop.fill(vg, &mut s.shapes);
            vg.iter_mut().for_each(|x| *x *= g);
        } else {
            vg.fill(g);
        }
        mix_frozen(v, false, len, len, t0, block, bus, s);
    }
    let sounded = over.unwrap_or(len);
    if p.stopped && v.silent() {
        let at = t0.saturating_add(sounded as u64);
        v.finish(at, FinishReason::Stopped, outbox);
    }
    sounded
}

/// Mixes `got` frames of a paused voice into its outputs at the gains it paused with (none of
/// them advance), times the first `n` per-frame gains in `s.vgain`: frames of `xbuf` from
/// `xdone` (`kept`), or of `input`.
#[allow(clippy::too_many_arguments)]
fn mix_frozen(
    v: &mut Voice,
    kept: bool,
    got: usize,
    n: usize,
    t0: SampleTime,
    block: usize,
    bus: &mut [f32],
    s: &mut Scratch,
) {
    let (Some(vg), Some(acc), Some(left)) =
        (s.vgain.get(..n), s.acc.get_mut(..n), s.tmp.get_mut(..n))
    else {
        return;
    };
    let shapes = &mut s.shapes;
    let v_stride = v.stride;
    let Voice {
        cue_out,
        out_trim,
        xp,
        in_gain,
        input,
        xbuf,
        xstride,
        xdone,
        channels,
        meter,
        width,
        fade_shapes,
        shut,
        ..
    } = v;
    let own = &**fade_shapes;
    let (src, stride, from) = if kept {
        (&*xbuf, *xstride, *xdone)
    } else {
        (&*input, v_stride, 0)
    };
    let (outs, ch) = (cue_out.len(), *channels);
    for (o, co) in cue_out.iter().enumerate().take(*width) {
        let co = co.current_own(shapes, own) * out_trim.get(o).map_or(1.0, Param::current);
        // As in `render_voice`: an output nothing reaches costs nothing (Pause All on many
        // voices × outputs renders every tail in one block).
        if co == 0.0
            || has_row(shut.closed, o)
            || (0..ch).all(|i| {
                xp.get(i * outs + o)
                    .is_none_or(|x| x.current_own(shapes, own) == 0.0)
            })
        {
            continue;
        }
        let Some(bo) = bus.get_mut(o * block..o * block + got) else {
            continue;
        };
        let gains = if shut.leaves(o) {
            left.copy_from_slice(vg);
            shut.fade(left, t0);
            &*left
        } else {
            vg
        };
        let inputs = src
            .chunks(stride)
            .take(ch)
            .map(|c| c.get(from..).unwrap_or_default());
        mix_output(bo, acc, &mut [], inputs, gains, meter.get_mut(o), |i, _| {
            let g = xp
                .get(i * outs + o)
                .map_or(0.0, |x| x.current_own(shapes, own))
                * in_gain.get(i).map_or(1.0, |p| p.current_own(shapes, own))
                * co;
            if g == 0.0 {
                XGain::Skip
            } else {
                XGain::Steady(g)
            }
        });
        #[cfg(test)]
        {
            s.metered += acc.len() as u64;
        }
    }
}

/// A gain at exactly 1.0 and not moving: multiplying by it changes nothing, so it is skipped
/// (an untrimmed voice pays nothing for its trims and input levels).
fn is_unity(p: &Param) -> bool {
    p.steady() == Some(1.0)
}

/// Zeroes the first `len` frames of each `block`-frame channel of `bus`.
pub(super) fn clear(bus: &mut [f32], block: usize, len: usize) {
    for b in bus.chunks_exact_mut(block) {
        b.iter_mut().take(len).for_each(|x| *x = 0.0);
    }
}

/// Copies interleaved `ch`-channel frames, `a` then `b` (one run, split anywhere: an `rtrb`
/// chunk wraps mid-frame when the ring's size is not a whole number of frames), into planar
/// `out`: channel `c` of frame `f` goes to `out[c * stride + at + f]`.
#[inline]
pub(super) fn deinterleave(
    a: &[f32],
    b: &[f32],
    ch: usize,
    out: &mut [f32],
    stride: usize,
    at: usize,
) {
    let Some(frames) = (a.len() + b.len()).checked_div(ch) else {
        return;
    };
    // Frame `fa` may be split by the wrap: the last `cut` samples of `a`, then `head`.
    let (fa, cut) = (a.len() / ch, a.len() % ch);
    let (head, rest) = b.split_at(if cut == 0 { 0 } else { (ch - cut).min(b.len()) });
    let split = a.get(fa * ch..).unwrap_or_default().iter().chain(head);
    for (c, x) in split.enumerate() {
        if let Some(d) = out.get_mut(c * stride + at + fa) {
            *d = *x;
        }
    }
    for c in 0..ch {
        let Some(dst) = out.get_mut(c * stride + at..c * stride + at + frames) else {
            continue;
        };
        let (da, db) = dst.split_at_mut(fa.min(dst.len()));
        let db = db.get_mut(usize::from(cut > 0)..).unwrap_or_default();
        let src = a
            .chunks_exact(ch)
            .zip(da)
            .chain(rest.chunks_exact(ch).zip(db));
        for (fr, d) in src {
            if let Some(x) = fr.get(c) {
                *d = *x;
            }
        }
    }
}

/// A crosspoint's gain over a segment: none (the input is not mixed), one value, or one per
/// frame, written to `tmp`.
enum XGain {
    Skip,
    Steady(f32),
    Frames,
}

/// Mixes a voice's input channels into one output's bus segment `bo`: input `i` times
/// `gain(i, tmp)` times the per-frame gain `h`. What it adds is summed in `acc` for the meter.
#[inline]
fn mix_output<'a>(
    bo: &mut [f32],
    acc: &mut [f32],
    tmp: &mut [f32],
    inputs: impl Iterator<Item = &'a [f32]>,
    h: &[f32],
    meter: Option<&mut f32>,
    mut gain: impl FnMut(usize, &mut [f32]) -> XGain,
) {
    acc.fill(0.0);
    for (i, inp) in inputs.enumerate() {
        let g = gain(i, tmp);
        let Some(inp) = inp.get(..bo.len()) else {
            continue;
        };
        match g {
            XGain::Skip => {}
            XGain::Steady(g) => {
                for (((b, a), x), h) in bo.iter_mut().zip(acc.iter_mut()).zip(inp).zip(h) {
                    let y = x * g * h;
                    *b += y;
                    *a += y;
                }
            }
            XGain::Frames => {
                let gh = tmp.iter().zip(h);
                for (((b, a), x), (g, h)) in bo.iter_mut().zip(acc.iter_mut()).zip(inp).zip(gh) {
                    let y = x * g * h;
                    *b += y;
                    *a += y;
                }
            }
        }
    }
    if let Some(m) = meter {
        track_all(m, acc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OfflineRenderer;
    use crate::mixer::{CommandKind, MixerConfig, VoiceId, VoiceStart};
    use rtrb::RingBuffer;

    /// A stereo voice in a 128-cue-output mixer renders its 2 cue outputs only, and its patch
    /// clears and mixes 2 bus rows: the wide matrix costs a 2-output show nothing.
    #[test]
    fn a_two_output_voice_costs_two_cue_outputs_in_a_128_row_mixer() {
        let cfg = MixerConfig {
            cue_outputs: 128,
            ..MixerConfig::default()
        };
        let (mut ctl, mixer) = Mixer::new(cfg).unwrap();
        let (mut tx, rx) = RingBuffer::new(8192);
        tx.push_entire_slice(&[0.5; 8192]).unwrap();
        let mut v = VoiceStart::new(VoiceId(1), rx, 2, 2);
        v.set_crosspoint(0, 0, 1.0);
        v.set_crosspoint(1, 1, 1.0);
        ctl.send(0, CommandKind::StartVoice(Box::new(v)));
        let mut r = OfflineRenderer::new(mixer);
        r.render(1000, &[]);
        let m = r.mixer_mut();
        assert_eq!(m.scratch.metered, 2 * 1000, "two outputs metered per frame");
        assert_eq!(m.voices[0].width, 2);
        assert_eq!(m.patches[0].rows, 2);
        assert!(m.patches[0].live);
    }

    #[test]
    fn a_pause_tail_meters_only_the_outputs_it_reaches() {
        let cfg = MixerConfig {
            output_channels: 8,
            ..MixerConfig::default()
        };
        let (mut ctl, mixer) = Mixer::new(cfg).unwrap();
        let (mut tx, rx) = RingBuffer::new(8192);
        tx.push_entire_slice(&[0.5; 8192]).unwrap();
        let mut v = VoiceStart::new(VoiceId(1), rx, 1, 8);
        v.set_crosspoint(0, 2, 1.0);
        ctl.send(0, CommandKind::StartVoice(Box::new(v)));
        ctl.send(1000, CommandKind::PauseVoice { voice: VoiceId(1) });
        let mut r = OfflineRenderer::new(mixer);
        r.render(1000, &[]);
        ctl.voice_meters();
        let before = r.mixer_mut().scratch.metered;
        let out = r.render(1000, &[]);
        // The 240-frame declick tail on the one routed output, nothing for the other seven.
        assert_eq!(r.mixer_mut().scratch.metered - before, 240);
        let peaks = ctl.voice_meters();
        assert_eq!(peaks.len(), 1);
        assert!(
            peaks[0]
                .1
                .iter()
                .enumerate()
                .all(|(o, p)| (o == 2) == (*p > 0.0))
        );
        assert!(
            out.chunks(8)
                .all(|f| f.iter().enumerate().all(|(o, x)| o == 2 || *x == 0.0))
        );
    }
}
