// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::print_stdout,
    clippy::print_stderr
)]

//! CPU budget gate (NFR-23, QA-06): 64 stereo voices with fades must render at least
//! 10x faster than real time, and a whole-matrix edit or Fade on three dense 64x64 voices must
//! keep every block within its time, as must voices whose effects fill the effects budget. Wall-clock dependent, so it is `#[ignore]`d and never part of
//! `cargo test`; CI runs it on the Intel runner with
//!
//! `cargo test --release -p openlab-audio --test cpu_budget -- --ignored --nocapture`
//!
//! One test function runs every measurement in sequence: parallel tests would compete for the
//! cores and skew each other's timings. `Instant` is used here and, by the device
//! callback adapter (`OutputHost::render`, one pair per callback for `engine_load`); the cost of
//! that pair is measured and reported here too.
//!
//! What is timed: only `OfflineRenderer::render_into` for one block at a time, i.e. the mixer
//! callback on the rendering thread (voice reads, fades, de-zipper, crosspoints, patch, output
//! stage, meters publishing). Not timed: filling the rings, sending commands, reading meters and
//! polling events (control-thread work between groups of blocks), and in the streamed variant
//! the disk workers' decoding and resampling, which run on their own threads.

mod common;
#[path = "common/gate.rs"]
mod gate;

use std::io::Cursor;
use std::time::{Duration, Instant};

use common::media::*;
use common::*;
use gate::{Gate, Gates, times_over};
use openlab_audio::effects::{EffectKind, EffectSpec};
use openlab_audio::{
    CommandKind, Curve, DiskStreamer, EffectCommand, EffectParam, Event, Fade, GainTarget, Media,
    MixerConfig, MixerController, OutputCommand, OutputPlace, OutputSide, Plays, StreamHandle,
    StreamRequest, StreamerConfig, VoiceId, plan, preload, probe_media,
};
use rtrb::Producer;

const CURVES: [Curve; 5] = [
    Curve::Linear,
    Curve::EqualPower,
    Curve::SCurve,
    Curve::Logarithmic,
    Curve::Exponential,
];

/// NFR-23 / QA-06: audio rendered per wall-clock second on the minimum-spec target class
/// (Intel CI runner) must be at least this.
const MIN_REALTIME_RATIO: f64 = 10.0;

/// First samples of every gate at block 512, each a run of its own; more if all are over.
const GATE_RUNS: usize = 3;

const RATE: u32 = 48_000;
const VOICES: u64 = 64;
const DEVICE_OUTPUTS: usize = 16;
/// Frames per group of blocks between control-thread work; divisible by 64, 256 and 512.
const GROUP: usize = 12_288;
const WARMUP_GROUPS: usize = 8;
/// Voices are replaced as they near their end, so about 64 stay audible while fades keep
/// running; the overlap of an old and a new voice needs a little headroom over 64.
const MAX_VOICES: usize = 96;
/// Steady-state life of a voice: 1.5 s fade-in, 2 s fade-out inside it (44 % of a voice's life
/// is spent in a curved fade, before the gain ramps are counted).
const LIFE: u64 = 8 * RATE as u64;
/// A voice's successor starts this long before its end (crossfade: fade-out meets fade-in).
const OVERLAP: u64 = RATE as u64 / 2;
/// 250 groups = 64.0 s of audio measured (NFR-23 asks for 60 s at least).
const MEASURED_GROUPS: usize = 250;
/// What the cases that are only reported measure.
const REPORTED_GROUPS: usize = 60;
const FAILSAFE: Duration = Duration::from_secs(60);

struct Stats {
    ratio: f64,
    p50_us: f64,
    p99_us: f64,
    max_us: f64,
    underrun_frames: u64,
    wall_ratio: f64,
    voices_started: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Feed {
    /// The test thread tops up each voice's ring between groups (rings only: deterministic).
    Rings,
    /// 44.1 kHz in-memory files through `DiskStreamer`, resampled to 48 kHz by its workers.
    Resampled,
}

/// Fills `tx` from the looping `src` (interleaved stereo) up to its free space.
fn top_up(tx: &mut Producer<f32>, src: &[f32], pos: &mut usize) {
    let mut free = tx.slots();
    while free > 0 {
        let n = free.min(src.len() - *pos);
        if tx.push_entire_slice(&src[*pos..*pos + n]).is_err() {
            break;
        }
        *pos = (*pos + n) % src.len();
        free -= n;
    }
}

/// One playing voice instance: its feed and the frame it started and ends at.
struct Live {
    start: u64,
    end: u64,
    life: u64,
    ring: Option<(Producer<f32>, Vec<f32>, usize)>,
    handle: Option<StreamHandle>,
}

/// Starts voice instances and keeps 64 slots occupied by replacing each voice as it ends.
struct Workload {
    streamer: Option<DiskStreamer>,
    shared: Option<std::sync::Arc<openlab_audio::Preloaded>>,
    next_id: u64,
    /// The index into `live` is not stable; a slot's current voice is found by `slot_voice`.
    slot_voice: Vec<VoiceId>,
    slot_end: Vec<u64>,
    live: Vec<Live>,
    started: u64,
}

impl Workload {
    fn new(feed: Feed) -> Result<Self, String> {
        let (streamer, shared) = match feed {
            Feed::Resampled => {
                let s = DiskStreamer::new(StreamerConfig::new(RATE))
                    .map_err(|e| format!("disk streamer: {e:?}"))?;
                let src = tone(72 * 44_100, 44_100);
                let bytes = wav(&src, 2, 44_100, Pcm::F32);
                let media = Media::Reader(Box::new(Cursor::new(bytes)), Some("wav".into()));
                (
                    Some(s),
                    Some(preload(media).map_err(|e| format!("preload: {e:?}"))?),
                )
            }
            Feed::Rings => (None, None),
        };
        Ok(Self {
            streamer,
            shared,
            next_id: 0,
            slot_voice: vec![VoiceId(0); VOICES as usize],
            slot_end: vec![0; VOICES as usize],
            live: Vec::new(),
            started: 0,
        })
    }

    /// Starts a voice of `life` frames in `slot` at frame `at`. The curves rotate with the
    /// voice's id, so every curve runs in both directions throughout the window.
    fn spawn(
        &mut self,
        ctl: &mut MixerController,
        slot: usize,
        at: u64,
        life: u64,
    ) -> Result<(), String> {
        let id = self.next_id;
        self.next_id += 1;
        self.started += 1;
        let vid = VoiceId(id);
        let (mut v, ring, handle) = match (&self.shared, self.streamer.as_mut()) {
            (Some(p), Some(d)) => {
                let info = probe_media(Media::Preloaded(p.clone()))
                    .map_err(|e| format!("probe: {e:?}"))?
                    .info;
                let slices = plan(
                    0..life.min(info.frames_at(RATE)),
                    &[],
                    &[Plays::Times(1)],
                    0,
                )
                .map_err(|e| format!("plan: {e:?}"))?;
                let prepared = d
                    .prepare(StreamRequest {
                        media: Media::Preloaded(p.clone()),
                        info,
                        seeking: openlab_audio::Seeking::Direct,
                        speed: openlab_audio::Speed::ONE,
                        slices,
                    })
                    .map_err(|e| format!("prepare: {e:?}"))?;
                // As the engine starts a voice: as wide as its patch (two cue outputs) in a
                // mixer of 128.
                let (v, h) = prepared.into_voice(vid, 2);
                (v, None, Some(h))
            }
            _ => {
                let (tx, rx) = rtrb::RingBuffer::new(RATE as usize * 2);
                let freq = 110.0 + 7.0 * (id % VOICES) as f64;
                let src: Vec<f32> = sine(RATE as usize, RATE, freq, 0.2)
                    .into_iter()
                    .flat_map(|s| [s, -s])
                    .collect();
                let v = openlab_audio::VoiceStart::new(vid, rx, 2, 2);
                (v, Some((tx, src, 0)), None)
            }
        };
        // Two cue outputs (0 and 1), onto device outputs through the voice's patch.
        v.set_crosspoint(0, 0, 1.0);
        v.set_crosspoint(1, 1, 1.0);
        v.patch = (slot % 4) as u16;
        v.gain = 0.5;
        v.fade_in = Fade::new(RATE as u64 * 3 / 2, CURVES[id as usize % 5]);
        // A slice table replaces `play_frames`.
        if v.slices.is_empty() {
            v.play_frames = Some(life);
        }
        v.fade_out = Fade::new(RATE as u64 * 2, CURVES[(id as usize / 5 + 2) % 5]);
        send_start(ctl, at, v);
        self.slot_voice[slot] = vid;
        self.slot_end[slot] = at + life;
        self.live.push(Live {
            start: at,
            end: at + life,
            life,
            ring,
            handle,
        });
        Ok(())
    }

    /// Initial lives are staggered from 4 s to 8 s, so starts, fade-ins and fade-outs spread
    /// evenly over the window from the first group on.
    fn start_all(&mut self, ctl: &mut MixerController) -> Result<(), String> {
        for slot in 0..VOICES as usize {
            let life = LIFE / 2 + LIFE / 2 * slot as u64 / VOICES;
            self.spawn(ctl, slot, 0, life)?;
        }
        Ok(())
    }

    /// Control-thread work for the group starting at `now`: replace ending voices, retire ended
    /// ones, feed the rings. Err when a streamed voice stalls.
    fn service(&mut self, ctl: &mut MixerController, now: u64) -> Result<(), String> {
        for slot in 0..VOICES as usize {
            if now + OVERLAP >= self.slot_end[slot] {
                self.spawn(ctl, slot, now, LIFE)?;
            }
        }
        self.live.retain(|l| now <= l.end + GROUP as u64);
        for l in &mut self.live {
            if let Some((tx, src, pos)) = &mut l.ring {
                top_up(tx, src, pos);
            }
            if let Some(h) = &l.handle {
                let need = (now.saturating_sub(l.start) + 2 * GROUP as u64).min(l.life);
                match h.wait_written(need, FAILSAFE) {
                    Ok(true) => {}
                    other => {
                        return Err(format!(
                            "stream stalled: written {} need {need} result {other:?} err {:?}",
                            h.frames_written(),
                            h.error()
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}

fn run(block: usize, feed: Feed, groups: usize) -> Result<Stats, String> {
    let cfg = MixerConfig {
        sample_rate: RATE,
        output_channels: DEVICE_OUTPUTS,
        max_block_frames: 512,
        max_voices: MAX_VOICES,
        ..MixerConfig::default()
    };
    let (mut ctl, mut r) = setup(cfg);
    for p in 0..4u16 {
        for c in 0..2u16 {
            ctl.send(
                0,
                CommandKind::SetPatchRouting {
                    patch: p,
                    cue_output: c,
                    device_output: 2 * p + c,
                    gain: 1.0,
                },
            );
        }
    }
    ctl.send(0, CommandKind::SetMaster { gain: 0.9 });
    let mut w = Workload::new(feed).map_err(|e| format!("setup: {e}"))?;
    w.start_all(&mut ctl).map_err(|e| format!("setup: {e}"))?;

    let mut out = vec![0.0f32; GROUP * DEVICE_OUTPUTS];
    let mut times = Vec::with_capacity(groups * (GROUP / block));
    let (mut ids, mut peaks) = (
        vec![VoiceId(0); ctl.voice_meter_capacity()],
        vec![0.0; ctl.voice_meter_capacity() * DEVICE_OUTPUTS],
    );
    let mut outs = [0.0f32; DEVICE_OUTPUTS];
    let mut measured = Duration::ZERO;
    let mut wall = Duration::ZERO;
    let mut finished = Vec::new();
    for g in 0..WARMUP_GROUPS + groups {
        let wall_start = Instant::now();
        let now = ctl.samples_rendered();
        // Control-thread work, untimed: replace and feed voices, ramps, meters, events.
        w.service(&mut ctl, now)
            .map_err(|e| format!("group {g}: {e}"))?;
        // Every second, 600 ms gain and crosspoint ramps on every voice: ramps in flight for
        // 60 % of the run, with the rest on the de-zipper's settled path. They cycle through
        // the curves by slot and run on top of the per-voice fade-in/out.
        if g % 4 == 0 {
            let up = (g / 4) % 2 == 0;
            for slot in 0..VOICES as usize {
                let voice = w.slot_voice[slot];
                let fade = Fade::new(RATE as u64 * 6 / 10, CURVES[(slot + g / 4) % 5]);
                let (a, b) = if up { (1.0, 0.6) } else { (0.5, 1.0) };
                ctl.send(
                    now,
                    CommandKind::Ramp {
                        voice,
                        target: GainTarget::CueOutput(0),
                        gain: a,
                        fade,
                    },
                );
                ctl.send(
                    now,
                    CommandKind::Ramp {
                        voice,
                        target: GainTarget::Crosspoint {
                            input: 1,
                            output: 1,
                        },
                        gain: b,
                        fade,
                    },
                );
            }
        }
        ctl.pump();
        wall += wall_start.elapsed();
        for chunk in out.chunks_mut(block * DEVICE_OUTPUTS) {
            let t = Instant::now();
            r.render_into(chunk, &[block]);
            let d = t.elapsed();
            if g >= WARMUP_GROUPS {
                measured += d;
                times.push(d.as_nanos() as f64 / 1000.0);
            }
        }
        // Meters are read at the UI's 30 Hz at most; here once a group (about 4 Hz).
        ctl.read_output_meters_into(&mut outs);
        ctl.read_voice_meters_into(&mut ids, &mut peaks);
        while let Some(e) = ctl.poll_event() {
            if let Event::VoiceFinished { voice, .. } = e {
                finished.push(voice);
            }
        }
        if let Some(v) = finished.iter().find(|v| w.slot_voice.contains(v)) {
            return Err(format!("voice {} ended before its replacement", v.0));
        }
    }
    if ctl.faults() != 0 {
        return Err(format!("{} faults", ctl.faults()));
    }
    if !out.iter().any(|s| *s != 0.0) || !out.iter().all(|s| s.is_finite()) {
        return Err("the mix is silent or not finite".into());
    }
    let audio_s = (groups * GROUP) as f64 / f64::from(RATE);
    times.sort_by(|a, b| a.total_cmp(b));
    let pct = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
    Ok(Stats {
        ratio: audio_s / measured.as_secs_f64(),
        p50_us: pct(0.5),
        p99_us: pct(0.99),
        max_us: times[times.len() - 1],
        underrun_frames: ctl.underrun_frames(),
        wall_ratio: audio_s / (measured + wall).as_secs_f64(),
        voices_started: w.started,
    })
}

/// Dense matrices: this many channels, each on every one of this many outputs.
const DENSE_MATRIX: usize = 64;
/// The block the dense cases are timed at, and what one may take: the whole block.
const DENSE_BLOCK: usize = 512;
const DENSE_BUDGET_MS: f64 = DENSE_BLOCK as f64 * 1000.0 / RATE as f64;

struct Dense {
    steady_ms: f64,
    worst_ms: f64,
    over_budget: usize,
}

/// `voices` voices of a dense matrix play; then one `RampSet` per voice, as the engine sends a
/// whole-matrix change, moves every gain (master, each output, each crosspoint) over `fade`.
/// Times every block of the ramp and a few after it. An edit's ramp is a block or two, so its
/// worst block is the figure; a Fade's lasts dozens.
///
/// With `shapes` above 1 the gains are shared out among that many sets of different lengths
/// (Fade cues running together, each moving its own crosspoints), interleaved in the order the
/// render walks them, so no two gains in a row are of one shape.
fn dense(voices: usize, fade: Fade, shapes: usize) -> Result<Dense, String> {
    let (ch, outs) = (DENSE_MATRIX, DENSE_MATRIX);
    let (mut ctl, mut r) = setup(MixerConfig {
        sample_rate: RATE,
        output_channels: outs,
        max_block_frames: DENSE_BLOCK,
        max_voices: 16,
        max_voice_channels: ch,
        ..MixerConfig::default()
    });
    const WARMUP_BLOCKS: usize = 20;
    let blocks = (fade.frames as usize + shapes * 97) / DENSE_BLOCK + 8;
    let frames = (WARMUP_BLOCKS + blocks) * DENSE_BLOCK;
    for id in 0..voices as u64 {
        let rx = source(&vec![0.01; ch * frames]);
        let mut v = openlab_audio::VoiceStart::new(VoiceId(id), rx, ch as u16, outs);
        v.crosspoints.fill(0.5);
        send_start(&mut ctl, 0, v);
    }
    let mut out = vec![0.0f32; DENSE_BLOCK * outs];
    let mut steady_ms: f64 = 0.0;
    for _ in 0..WARMUP_BLOCKS {
        ctl.pump();
        let t = Instant::now();
        r.render_into(&mut out, &[DENSE_BLOCK]);
        steady_ms = steady_ms.max(t.elapsed().as_secs_f64() * 1e3);
    }
    let mut sets = vec![vec![(GainTarget::Master, 0.5)]; 1];
    sets.resize(shapes, Vec::new());
    for o in 0..outs as u16 {
        sets[0].push((GainTarget::CueOutput(o), 0.5));
        for input in 0..ch as u16 {
            let k = (usize::from(o) * ch + usize::from(input)) % shapes;
            sets[k].push((GainTarget::Crosspoint { input, output: o }, 0.25));
        }
    }
    let at = ctl.samples_rendered();
    for id in 0..voices as u64 {
        for (k, gains) in sets.iter().enumerate() {
            // The shortest ramp is `fade`, each later set a little longer.
            let frames = fade.frames + k as u64 * 97;
            let set = CommandKind::RampSet {
                voice: VoiceId(id),
                gains: gains.clone().into(),
                fade: Fade::new(frames, fade.curve),
            };
            ctl.send(at, set);
        }
    }
    if ctl.held() != 0 {
        return Err(format!("{} commands held", ctl.held()));
    }
    let (mut worst_ms, mut over_budget): (f64, usize) = (0.0, 0);
    for _ in 0..blocks {
        ctl.pump();
        let t = Instant::now();
        r.render_into(&mut out, &[DENSE_BLOCK]);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        worst_ms = worst_ms.max(ms);
        over_budget += usize::from(ms > DENSE_BUDGET_MS);
    }
    if ctl.faults() != 0 || ctl.underrun_frames() != 0 {
        return Err(format!(
            "{} faults, {} underrun frames",
            ctl.faults(),
            ctl.underrun_frames()
        ));
    }
    // Each voice: 64 channels at 0.01 × crosspoint 0.25 × output 0.5 × master 0.5. The ramp
    // arrived, on every output.
    let arrived = voices as f32 * 0.04;
    if !out.iter().all(|s| (s - arrived).abs() < 1e-4) {
        return Err("the mix is not where the ramp ends".into());
    }
    Ok(Dense {
        steady_ms,
        worst_ms,
        over_budget,
    })
}

/// A dense case's worst block against the block's own length: over it, the device hears a dropout
/// on every output.
fn gate_dense(gates: &mut Gates, name: &str, voices: usize, fade: Fade, shapes: usize) {
    let sample = || {
        let d = dense(voices, fade, shapes).expect("the dense workload must run cleanly");
        d.worst_ms / 1e3
    };
    let mut worst: Vec<f64> = (0..GATE_RUNS).map(|_| sample()).collect();
    // The best run: an overrun of the mixer's own comes in each.
    let gate = Gate::time(Duration::from_secs_f64(DENSE_BUDGET_MS / 1e3));
    let what = format!("{name}, {voices}x{DENSE_MATRIX}x{DENSE_MATRIX}: worst block");
    gates.sample_again(gate, &mut worst, sample);
    gates.judge(&what, gate, &worst);
}

fn report_dense(name: &str, voices: usize, d: &Dense) {
    println!(
        "{name} {voices}x{DENSE_MATRIX}x{DENSE_MATRIX} block={DENSE_BLOCK}: worst {:.2} ms, steady {:.2} ms, budget {DENSE_BUDGET_MS:.2} ms, {} blocks over",
        d.worst_ms, d.steady_ms, d.over_budget
    );
}

/// Shares of the time a block may take.
struct EffectsLoad {
    voices: usize,
    /// The middle block and the worst one while the voices play.
    playing: f64,
    worst: f64,
    /// The same while new voices start over their tails: the de-zipper's length.
    burst: f64,
    worst_burst: f64,
    /// The first of those blocks: every new voice starts in it.
    starts: f64,
    /// The middle block of those that commands cut into parts of two frames.
    cut: f64,
}

/// A device's voice pool.
const POOL: usize = 128;

/// Voices of `channels` channels playing through `kinds` until the effects budget is full, every
/// value moving all the time; then they all end, and while they ring as many new ones start, so for
/// the de-zipper's length the mixer runs twice the budget.
fn effects_load(kinds: &[EffectKind], channels: u16, block: usize) -> Result<EffectsLoad, String> {
    let (mut ctl, mut r) = setup(MixerConfig {
        sample_rate: RATE,
        max_block_frames: DENSE_BLOCK,
        // As a device's mixer has: with the cheapest effects the new voices cut tails short.
        max_voices: POOL,
        max_voice_channels: 24,
        ..config(2)
    });
    let specs: Vec<EffectSpec> = kinds.iter().map(|k| EffectSpec::new(*k)).collect();
    // 1.7 s; the control thread's part comes every 512 frames. At the short blocks, where the middle
    // one is judged, 0.6 s tells as much, but of a delay, which reads nothing until its time is past.
    let long = block >= WHOLE_BLOCK || kinds.contains(&EffectKind::Delay);
    let blocks = if long { 160 } else { 60 } * 512 / block;
    let len = (blocks * block) as u64;
    let mut out = vec![0.0f32; block * 2];
    let block_s = block as f64 / f64::from(RATE);
    let mut voices = 0;
    let (mut playing, mut burst) = (Vec::with_capacity(blocks), Vec::with_capacity(blocks));
    let mut cut = Vec::new();
    let noise = noise_like(len as usize * usize::from(channels));
    // The budget goes by the block size the mixer has seen.
    r.render_into(&mut out, &[block]);
    let start = ctl.samples_rendered();
    for round in 0..2u64 {
        let first = round * 1000;
        let mut id = first;
        while let Some(fx) = Some(())
            .filter(|()| id - first < POOL as u64)
            .and_then(|()| admit(&mut ctl, channels, &specs).ok())
        {
            let mut v = voice(&ctl, id, source(&noise), channels);
            v.effects = Some(fx);
            send_start(&mut ctl, start + round * len, v);
            id += 1;
        }
        voices = (id - first) as usize;
        for b in 0..blocks {
            // Only the start of the second round is timed.
            if round == 1 && (b * block) as u64 > openlab_audio::dezip_frames(RATE) {
                break;
            }
            // Every value of every effect sets out again before it arrives.
            if (b * block).is_multiple_of(2048) {
                let at = if (b * block).is_multiple_of(4096) {
                    0.3
                } else {
                    0.6
                };
                for v in first..id {
                    let values = kinds.iter().enumerate().flat_map(|(e, k)| {
                        let to = move |p: &openlab_audio::effects::ParamSpec| {
                            p.min + (p.max - p.min) * at
                        };
                        let params = k.params().iter().enumerate();
                        params.map(move |(n, p)| EffectParam {
                            effect: e as u8,
                            param: n as u8,
                            // Switches on: every band and the limiter work.
                            value: if p.max == 1.0 { 1.0 } else { to(p) },
                        })
                    });
                    let (voice, values) = (VoiceId(v), values.collect());
                    let now = ctl.samples_rendered();
                    ctl.send_effects(now, EffectCommand::Set { voice, values });
                }
            }
            let cuts = round == 0 && block == WHOLE_BLOCK && b + 8 >= blocks;
            if cuts {
                let now = ctl.samples_rendered();
                for at in (now..now + block as u64).step_by(2) {
                    let ramp = CommandKind::Ramp {
                        voice: VoiceId(first),
                        target: GainTarget::Master,
                        gain: 0.5,
                        fade: Fade::NONE,
                    };
                    ctl.send(at, ramp);
                }
            }
            if (b * block).is_multiple_of(512) {
                ctl.pump();
            }
            let t = Instant::now();
            r.render_into(&mut out, &[block]);
            let share = t.elapsed().as_secs_f64() / block_s;
            if cuts {
                cut.push(share);
            } else if round == 0 {
                playing.push(share);
            } else {
                burst.push(share);
            }
        }
        if round == 0 {
            // They end with this sample, and only ring from it on.
            r.render_into(&mut out[..2], &[1]);
            if ctl.ringing_voices().count() != voices {
                return Err("not every voice rings".into());
            }
        }
    }
    let rejected =
        std::iter::from_fn(|| ctl.poll_event()).any(|e| matches!(e, Event::VoiceRejected { .. }));
    if rejected || ctl.faults() != 0 || ctl.faulted_effects() != 0 || ctl.underrun_frames() != 0 {
        return Err("a voice was rejected, faulted or starved".into());
    }
    let middle_and_worst = |mut shares: Vec<f64>| {
        shares.sort_by(f64::total_cmp);
        let worst = shares.last().copied().unwrap_or(0.0);
        (shares.get(shares.len() / 2).copied().unwrap_or(0.0), worst)
    };
    let starts = burst.first().copied().unwrap_or(0.0);
    let ((playing, worst), (burst, worst_burst)) =
        (middle_and_worst(playing), middle_and_worst(burst));
    Ok(EffectsLoad {
        voices,
        playing,
        worst,
        burst,
        worst_burst,
        starts,
        cut: middle_and_worst(cut).0,
    })
}

/// Pairs of outputs with effects in the gated case.
const OUTPUT_CHAINS: u16 = 8;
/// The blocks it is timed at: small ones, where the control thread still admits so many.
const OUTPUT_BLOCKS: [usize; 2] = [64, 32];

/// Blocks of [`OUTPUT_CHAINS`] pairs of outputs through all four effects, every value moving, a
/// stereo voice on each and cue outputs and device outputs in turn: the middle block's share of its
/// time, the worst one's, and the worst while the chains only ring.
fn output_chains_load(block: usize) -> Result<[f64; 3], String> {
    let outs = 2 * usize::from(OUTPUT_CHAINS);
    let (mut ctl, mut r) = setup(MixerConfig {
        sample_rate: RATE,
        max_block_frames: DENSE_BLOCK,
        ..config(outs)
    });
    let mut out = vec![0.0f32; block * outs];
    r.render_into(&mut out, &[block]);
    let start = ctl.samples_rendered();
    let kinds = EffectKind::ALL;
    let specs = kinds.map(EffectSpec::new);
    let blocks = 60 * 512 / block;
    let noise = noise_like(blocks * block * 2);
    let mut places = Vec::new();
    for k in 0..OUTPUT_CHAINS {
        let side = if k % 2 == 0 {
            OutputSide::Cue(2 * k)
        } else {
            OutputSide::Device(2 * k)
        };
        let output = OutputPlace {
            patch: 0,
            side,
            pair: true,
        };
        let effects = Some(admit(&mut ctl, 2, &specs).map_err(|e| e.to_string())?);
        ctl.send_outputs(start, OutputCommand::Replace { output, effects });
        places.push(output);
        let id = u64::from(k);
        let mut v = openlab_audio::VoiceStart::new(VoiceId(id), source(&noise), 2, outs);
        v.set_crosspoint(0, usize::from(2 * k), 1.0);
        v.set_crosspoint(1, usize::from(2 * k) + 1, 1.0);
        send_start(&mut ctl, start, v);
    }
    let block_s = block as f64 / f64::from(RATE);
    let (mut playing, mut ringing) = (Vec::new(), Vec::new());
    for b in 0..2 * blocks {
        if (b * block).is_multiple_of(2048) {
            let up = (b * block).is_multiple_of(4096);
            for output in &places {
                let values = kinds.iter().enumerate().flat_map(|(e, k)| {
                    k.params()
                        .iter()
                        .enumerate()
                        .map(move |(n, p)| EffectParam {
                            effect: e as u8,
                            param: n as u8,
                            value: match p.max == 1.0 {
                                true => 1.0,
                                false => p.min + (p.max - p.min) * if up { 0.3 } else { 0.6 },
                            },
                        })
                });
                let (output, values) = (*output, values.collect());
                ctl.send_outputs(
                    ctl.samples_rendered(),
                    OutputCommand::Set { output, values },
                );
            }
        }
        if (b * block).is_multiple_of(512) {
            ctl.pump();
        }
        let t = Instant::now();
        r.render_into(&mut out, &[block]);
        let share = t.elapsed().as_secs_f64() / block_s;
        if b < blocks {
            &mut playing
        } else {
            &mut ringing
        }
        .push(share);
    }
    if ctl.faults() != 0 || ctl.faulted_effects() != 0 || ctl.underrun_frames() != 0 {
        return Err("a chain faulted or a voice starved".into());
    }
    if ctl.sounding_patches() != 1 {
        return Err("the outputs do not ring".into());
    }
    playing.sort_by(f64::total_cmp);
    let worst = |shares: &[f64]| shares.iter().copied().fold(0.0, f64::max);
    Ok([playing[playing.len() / 2], worst(&playing), worst(&ringing)])
}

/// The worst block of [`output_chains_load`], playing or ringing.
fn gate_output_chains(gates: &mut Gates, block: usize) {
    let mut middle = f64::MAX;
    let mut sample = || {
        let [share, worst, ringing] =
            output_chains_load(block).expect("the output effects must run cleanly");
        middle = middle.min(share);
        worst.max(ringing)
    };
    let mut worsts: Vec<f64> = (0..SHORT_BLOCK_RUNS).map(|_| sample()).collect();
    gates.sample_again(Gate::block(), &mut worsts, sample);
    let what = format!(
        "output effects {OUTPUT_CHAINS}x2ch block={block} (middle block {:.0} %): worst block",
        middle * 100.0
    );
    // The best run: a processor taken away for longer than such a block is not the mixer's cost.
    gates.judge(&what, Gate::block(), &worsts);
}

/// White noise at a low level, the same every time.
fn noise_like(samples: usize) -> Vec<f32> {
    let mut x = 1u32;
    std::iter::repeat_with(|| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        (x as f32 / u32::MAX as f32 - 0.5) * 0.1
    })
    .take(samples)
    .collect()
}

/// The block length at which a late block can be told from a processor taken away: at the shortest
/// ones, that alone is more than a block.
const WHOLE_BLOCK: usize = 512;

/// A full effects budget against the block's time, new voices over their tails included: the worst
/// block at [`WHOLE_BLOCK`]; at shorter ones the middle block and the one all the voices start in.
fn gate_effects(gates: &mut Gates, name: &str, kinds: &[EffectKind], channels: u16, block: usize) {
    let whole = block >= WHOLE_BLOCK;
    let runs = if whole { GATE_RUNS } else { SHORT_BLOCK_RUNS };
    let mut loads: Vec<EffectsLoad> = Vec::new();
    let mut sample = || {
        let l =
            effects_load(kinds, channels, block).expect("the effects workload must run cleanly");
        let share = if whole {
            // With many voices such parts mostly wait for memory, each voice's in turn, for every
            // part again: reported only. 48 reverbs take about all of the block.
            let cut = if kinds.len() > 1 { l.cut } else { 0.0 };
            l.worst.max(l.worst_burst).max(cut)
        } else {
            l.playing.max(l.burst).max(l.starts)
        };
        loads.push(l);
        share
    };
    let mut shares: Vec<f64> = (0..runs).map(|_| sample()).collect();
    gates.sample_again(Gate::block(), &mut shares, sample);
    let least = |of: fn(&EffectsLoad) -> f64| {
        let shares = loads.iter().map(of);
        shares.fold(f64::MAX, f64::min) * 100.0
    };
    println!(
        "  best of each: blocks take {:.0} %, worst {:.0} %; over tails {:.0} %, worst {:.0} %, starting {:.0} %; cut up {:.0} %",
        least(|l| l.playing),
        least(|l| l.worst),
        least(|l| l.burst),
        least(|l| l.worst_burst),
        least(|l| l.starts),
        least(|l| l.cut)
    );
    let voices = loads.first().map_or(0, |l| l.voices);
    let what = format!("effects {name} x{channels}ch block={block}, {voices} voices");
    // The best run: a late block of the mixer's own comes in each.
    gates.judge(&what, Gate::block(), &shares);
}

/// Independent runs at blocks a single preemption makes late.
const SHORT_BLOCK_RUNS: usize = 5;

/// Mean cost of the `Instant::now` + `elapsed` pair `OutputHost::render` adds per callback.
fn instant_pair_ns() -> f64 {
    const PAIRS: u32 = 200_000;
    let start = Instant::now();
    let mut sink = Duration::ZERO;
    for _ in 0..PAIRS {
        let t = std::hint::black_box(Instant::now());
        sink += t.elapsed();
    }
    std::hint::black_box(sink);
    start.elapsed().as_nanos() as f64 / f64::from(PAIRS)
}

fn report(name: &str, block: usize, s: &Stats) {
    println!(
        "{name} block={block:>3}: {:.1}x real time (render only), p50 {:.1} us  p99 {:.1} us  max {:.1} us  (budget per block {:.0} us), underrun frames {}, voices started {}, incl. control/feed work {:.1}x",
        s.ratio,
        s.p50_us,
        s.p99_us,
        s.max_us,
        block as f64 / f64::from(RATE) * 1e6,
        s.underrun_frames,
        s.voices_started,
        s.wall_ratio
    );
}

/// Report-only measurement: a stall or a failed check is printed, never asserted.
fn report_only(name: &str, block: usize, feed: Feed) {
    match run(block, feed, REPORTED_GROUPS) {
        Ok(s) => report(name, block, &s),
        Err(e) => println!("{name} block={block:>3}: not measured: {e}"),
    }
}

/// Other load makes samples slower, so a gate that is over takes more; code that is itself too slow
/// is over in all of them and fails, and the whole run stays bounded.
#[test]
fn a_gate_that_is_over_samples_again_and_slow_code_still_fails() {
    let (spare, quick) = (100, Duration::ZERO);
    let take = |gates: &mut Gates, gate, first: &[f64], more: &[f64]| {
        let (mut samples, mut more) = (first.to_vec(), more.iter().cycle());
        gates.sample_again(gate, &mut samples, || *more.next().unwrap());
        gates.judge("work", gate, &samples);
        samples.len() - first.len()
    };
    // Under the limit at once, and only on the third time again.
    let mut gates = Gates::new(spare, quick);
    assert_eq!(take(&mut gates, Gate::block(), &[1.4, 0.9], &[]), 0);
    assert_eq!(
        take(&mut gates, Gate::block(), &[1.4, 1.3], &[2.0, 1.1, 0.8]),
        3
    );
    assert_eq!(take(&mut gates, Gate::speed(10.0), &[8.0], &[9.0, 12.0]), 2);
    gates.finish();
    let fails = |gates: Gates| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gates.finish())).is_err()
    };
    // A little too slow each time, whatever else the machine does.
    let mut gates = Gates::new(spare, quick);
    let slow = [1.01, 1.7, 3.0];
    let again = take(&mut gates, Gate::block(), &[1.02, 1.5], &slow);
    assert!((5..=20).contains(&again), "{again} samples again");
    assert!(fails(gates));
    // By the worst one nothing is taken again, and all gates together take no more than there are.
    let mut gates = Gates::new(spare, quick);
    let worst = Gate::block().by_worst();
    assert_eq!(take(&mut gates, worst, &[0.5, 1.2], &[0.5]), 0);
    assert!(fails(gates));
    let mut gates = Gates::new(7, quick);
    let again: usize = (0..3)
        .map(|_| take(&mut gates, Gate::block(), &[1.2], &[1.1]))
        .sum();
    assert_eq!(again, 7);
    assert!(fails(gates));
}

/// A ratio, or several gates measured by one round, takes more rounds while any of them is over,
/// within the same bounds.
#[test]
fn a_round_is_taken_again_while_a_gate_of_it_is_over() {
    let ms = Duration::from_millis;
    let (step, quick) = (Gate::time(ms(10)), Duration::ZERO);
    assert!(step.over_time(&[ms(11)]) && !step.over_time(&[ms(11), ms(9)]));
    assert!(!step.by_worst().over_time(&[ms(11)]));
    // Over by the ratio of the bests, until a round brings a quicker sample.
    let mut samples = (vec![ms(30)], vec![ms(10)]);
    assert!(times_over(2.0, &samples.0, &samples.1));
    let over = |(a, b): &(Vec<Duration>, Vec<Duration>)| times_over(2.0, a, b);
    let mut gates = Gates::new(100, quick);
    let mut next = [(40, 11), (19, 12)].into_iter();
    gates.again_while(&mut samples, over, |(a, b)| {
        let (more, base) = next.next().unwrap();
        a.push(ms(more));
        b.push(ms(base));
    });
    assert_eq!(samples.0.len(), 3);
    gates.judge_times("ratio", 2.0, &samples.0, &samples.1);
    gates.finish();
    // A ratio is not let off by one lucky round (a slow base): all are taken, and the bests judged.
    let slow = || (vec![ms(40)], vec![ms(10)]);
    let (mut samples, mut round) = (slow(), 0);
    let mut gates = Gates::new(100, quick);
    gates.again_in_full(&mut samples, over, |(a, b)| {
        round += 1;
        a.push(ms(40));
        b.push(ms(if round == 1 { 30 } else { 10 }));
    });
    assert_eq!(round, 12);
    assert!(over(&samples));
    // Under from the start: none.
    gates.again_in_full(&mut (vec![ms(10)], vec![ms(10)]), over, |_| round += 1);
    assert_eq!(round, 12);
    // Never under: the rounds one gate may take, then what is left of the run's.
    let mut gates = Gates::new(20, quick);
    let taken = [0; 3].map(|_| {
        let mut rounds = 0;
        gates.again_while(&mut rounds, |_| true, |rounds| *rounds += 1);
        rounds
    });
    assert_eq!(taken, [12, 8, 0]);
}

#[test]
#[ignore = "wall-clock CPU budget gate (NFR-23, QA-06); run with --release -- --ignored --nocapture"]
fn sixty_four_stereo_voices_with_fades_render_at_least_ten_times_real_time() {
    if cfg!(debug_assertions) {
        eprintln!("cpu_budget: skipped in a debug build; use `cargo test --release`");
        return;
    }
    let mut gates = Gates::default();
    let mut run_no = 0;
    let mut sample = || {
        let s =
            run(512, Feed::Rings, MEASURED_GROUPS).expect("the gated workload must run cleanly");
        run_no += 1;
        report(&format!("rings  #{run_no}"), 512, &s);
        assert_eq!(
            s.underrun_frames, 0,
            "a starved voice would flatter the ratio"
        );
        s.ratio
    };
    let mut speeds: Vec<f64> = (0..GATE_RUNS).map(|_| sample()).collect();
    // The best run: a noisy neighbour slows some, a mixer that costs more slows each.
    let (what, gate) = ("64 voices (NFR-23, QA-06)", Gate::speed(MIN_REALTIME_RATIO));
    gates.sample_again(gate, &mut speeds, sample);
    gates.judge(what, gate, &speeds);
    // A whole-matrix edit (its 10 ms ramp) and a half-second Fade of every
    // gain on dense matrices: gated on the worst block, since one overrun is a dropout.
    let edit = Fade::new(RATE as u64 / 100, Curve::Linear);
    let fade = Fade::new(RATE as u64 / 2, Curve::SCurve);
    gate_dense(&mut gates, "dense edit", 3, edit, 1);
    gate_dense(&mut gates, "dense fade", 3, fade, 1);
    gate_dense(&mut gates, "dense nine Fades", 3, fade, 9);
    // The effects budget, full, in the kinds of chain it is made of and in the widest voice.
    let strip = [EffectKind::Eq, EffectKind::Compressor, EffectKind::Reverb];
    for block in [WHOLE_BLOCK, 64, 32, 16] {
        for (name, kinds, channels) in [
            ("eq", &strip[..1], 2),
            ("compressor", &strip[1..2], 1),
            ("delay", &[EffectKind::Delay][..], 2),
            ("reverb", &strip[2..], 2),
            ("strip", &strip[..], 2),
            ("strip", &strip[..], 24),
        ] {
            gate_effects(&mut gates, name, kinds, channels, block);
        }
    }
    for block in OUTPUT_BLOCKS {
        gate_output_chains(&mut gates, block);
    }
    // What timing the callback adds to one: the best, as anything else only adds to it.
    let pairs: Vec<Duration> = (0..5)
        .map(|_| Duration::from_secs_f64(instant_pair_ns() / 1e9))
        .collect();
    let smallest = Duration::from_secs_f64(64.0 / f64::from(RATE));
    gates.judge_time("engine_load timing", Gate::time(smallest / 100), &pairs);
    match dense(10, fade, 1) {
        Ok(d) => report_dense("dense fade", 10, &d),
        Err(e) => println!("dense fade 10 voices: not measured: {e}"),
    }
    // Reported only: smaller blocks cost more per second of audio, and
    // resampling runs on the disk workers, not the rendering thread.
    report_only("rings    ", 256, Feed::Rings);
    report_only("rings    ", 64, Feed::Rings);
    report_only("resampled", 512, Feed::Resampled);
    gates.finish();
}
