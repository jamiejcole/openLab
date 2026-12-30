// SPDX-License-Identifier: GPL-3.0-or-later

//! Real-time safety (NFR-02): no allocation in `process` on any path, and faults (underrun, pool
//! exhaustion, full queues, bad commands) degrade to silence plus an event, never a panic.

mod common;

use common::*;
use openlab_audio::effects::{EffectKind, EffectSpec, MAX_EFFECTS};
use openlab_audio::{
    CommandKind, Curve, EVENT_CAPACITY, EffectCommand, EffectParam, Event, Fade, FadeEnvelope,
    FadeShape, FinishReason, GainTarget, MAX_RAMP_SET, MixerConfig, MixerController,
    OfflineRenderer, OutputCommand, OutputPlace, OutputSide, PENDING_CAPACITY, Plays, RejectReason,
    ShapeDomain, ShapeKind, ShapeSide, ShapedRamp, Slice, VoiceEffects, VoiceId, VoiceStart,
};

#[test]
fn no_allocation_across_a_busy_voice_lifecycle() {
    let cfg = MixerConfig {
        output_channels: 8,
        max_block_frames: 256,
        max_voices: 80,
        ..MixerConfig::default()
    };
    let (mut ctl, mut r) = setup(cfg);
    let stereo: Vec<f32> = (0..3000)
        .flat_map(|i| [i as f32 * 1e-4, -(i as f32) * 1e-4])
        .collect();
    let curves = [
        Curve::Linear,
        Curve::EqualPower,
        Curve::SCurve,
        Curve::Logarithmic,
        Curve::Exponential,
    ];
    for id in 0..64u64 {
        let mut v = voice(&ctl, id, source(&stereo), 2);
        v.patch = (id % 3) as u16;
        v.fade_in = Fade::new(200, curves[id as usize % 5]);
        if id % 3 == 0 {
            v.play_frames = Some(2000);
            v.fade_out = Fade::new(300, curves[(id as usize + 2) % 5]);
        }
        // A built-in fade on the cue's own shape, some kept to the file.
        if id % 2 == 1 {
            v.envelope = FadeEnvelope {
                shape: Some(bent_as(ShapeKind::Custom, 0.7, ShapeDomain::Linear)),
                in_before: id % 4 * 50,
                out_after: id % 4 * 100,
            };
        }
        // A voice taking over from another: a hand-over crossfade on top of its fades.
        if id % 3 == 0 {
            v.crossfade = Fade::new(120, Curve::Linear);
        }
        // Trims and input levels given with the start; others ramp below.
        if id % 5 == 2 {
            v.trim = 0.5;
            v.output_trims = vec![1.0, 0.25];
            v.inputs = vec![0.7];
        }
        // A table with a loop inside its fade-out, the fade replayed by file frame each pass,
        // and a last slice whose end moves while it plays (the fade-out glides to the new end).
        if id % 6 == 1 {
            v.slices = vec![
                Slice {
                    index: 0,
                    start: 0,
                    frames: 500,
                    plays: Plays::Times(2),
                },
                Slice {
                    index: 1,
                    start: 500,
                    frames: 1_000,
                    plays: Plays::Times(1),
                },
            ];
            v.fade_out = Fade::new(700, curves[id as usize % 5]);
        }
        v.show = u64::from(id >= 48);
        send_start(&mut ctl, id * 7, v);
        // A slip each way, taken by varispeed over the segments that follow.
        ctl.send(
            100 + id,
            CommandKind::SlipVoice {
                voice: VoiceId(id),
                frames: if id % 2 == 0 { 3 } else { -3 },
            },
        );
        ctl.send(
            1_500 + id,
            CommandKind::HushVoice {
                voice: VoiceId(id),
                fade: Fade::new(300, Curve::Linear),
                ring: id % 2 == 0,
            },
        );
        // An end moved: ignored without a table to cut, a glide with one.
        let entry = if id % 6 == 1 { 1 } else { 0 };
        ctl.send(
            700 + id,
            CommandKind::EndAt {
                voice: VoiceId(id),
                entry,
                frames: 800,
            },
        );
        let target = GainTarget::Crosspoint {
            input: 1,
            output: (id % 8) as u16,
        };
        let fade = Fade::new(400, curves[id as usize % 5]);
        ctl.send(
            500 + id,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target,
                gain: 0.5,
                fade,
            },
        );
        ctl.send(
            600 + id,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target: GainTarget::Master,
                gain: 0.7,
                fade: Fade::NONE,
            },
        );
        let plain = [
            GainTarget::Trim,
            GainTarget::CueOutputTrim((id % 8) as u16),
            GainTarget::Input((id % 2) as u16),
        ];
        ctl.send(
            650 + id,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target: plain[id as usize % 3],
                gain: 0.6,
                fade: if id % 2 == 0 {
                    Fade::new(300, curves[id as usize % 5])
                } else {
                    Fade::NONE
                },
            },
        );
        let fade = if id % 2 == 0 {
            Fade::new(250, Curve::SCurve)
        } else {
            Fade::NONE
        };
        if id % 4 == 1 {
            ctl.send(
                1500 + id,
                CommandKind::StopVoice {
                    voice: VoiceId(id),
                    fade,
                },
            );
        }
    }
    // The sweep of a whole show, sent after its starts: it cuts the last 16 voices while they
    // play, some in their own fade-out, but for the 4 stopped before.
    ctl.send(
        2_050,
        CommandKind::StopShow {
            show: 1,
            guest: false,
        },
    );
    let (_keep_open, starving) = open_source(1000, &[0.1; 200]);
    start(&mut ctl, 0, 100, starving, 1);
    ctl.send(
        900,
        CommandKind::SetPatchRouting {
            patch: 1,
            cue_output: 1,
            device_output: 4,
            gain: 0.5,
        },
    );
    ctl.send(950, CommandKind::SetMaster { gain: 0.8 });

    let mut out = vec![0.0; 8 * 4000];
    no_alloc(|| r.render_into(&mut out, &[1, 64, 333, 7, 1024, 128]));

    assert!(out.iter().all(|s| s.is_finite()));
    assert!(out.iter().any(|s| *s != 0.0));
    assert_eq!(ctl.stray_voices(), 12, "the sweep reached the voices");
    let ev = events(&mut ctl);
    let finished = ev
        .iter()
        .filter(|e| matches!(e, Event::VoiceFinished { .. }))
        .count();
    assert_eq!(
        finished, 64,
        "every streamed voice ends by stop, out point or end of stream"
    );
    assert!(ev.contains(&Event::Underrun {
        voice: VoiceId(100),
        at: 200
    }));
    assert_eq!(ctl.collect_returns(), 64);
    assert_eq!(ctl.faults(), 0);
    assert_eq!(ctl.leaked_returns(), 0);
    assert_eq!(ctl.dropped_events(), 0);
}

/// Pause and resume on every path (CUE-05): declick tails split across blocks, ramps on paused
/// voices, re-keying, an id collision, stops while paused, a devamp while paused, a starving
/// voice paused mid-underrun, and pause plus resume on the start sample.
#[test]
fn no_allocation_across_pause_and_resume() {
    let cfg = MixerConfig {
        output_channels: 4,
        max_block_frames: 256,
        max_voices: 40,
        ..MixerConfig::default()
    };
    let (mut ctl, mut r) = setup(cfg);
    let stereo: Vec<f32> = (0..6000)
        .flat_map(|i| [i as f32 * 1e-4, -(i as f32) * 1e-4])
        .collect();
    let pause = |voice: u64| CommandKind::PauseVoice {
        voice: VoiceId(voice),
    };
    let resume = |voice: u64, new_id: u64| CommandKind::ResumeVoice {
        voice: VoiceId(voice),
        new_id: VoiceId(new_id),
    };
    for id in 0..32u64 {
        let mut v = voice(&ctl, id, source(&stereo), 2);
        v.fade_in = Fade::new(100, Curve::EqualPower);
        if id % 2 == 0 {
            v.play_frames = Some(5000);
            v.fade_out = Fade::new(400, Curve::SCurve);
        } else {
            // A paused voice's tails are heard through its trims and input levels.
            v.trim = 0.5;
            v.output_trims = vec![0.5, 1.0];
            v.inputs = vec![1.0, 0.5];
        }
        send_start(&mut ctl, id * 3, v);
        let fade = Fade::new(700, Curve::Exponential);
        ctl.send(
            200 + id,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target: GainTarget::Master,
                gain: 0.3,
                fade,
            },
        );
        ctl.send(300 + id * 11, pause(id));
        ctl.send(
            900,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target: GainTarget::CueOutput(1),
                gain: 0.5,
                fade: Fade::NONE,
            },
        );
        ctl.send(
            950,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target: GainTarget::CueOutputTrim(0),
                gain: 0.25,
                fade: Fade::new(100, Curve::Linear),
            },
        );
        match id % 4 {
            0 => ctl.send(1200 + id, resume(id, 100 + id)),
            // Collides with voice 0's new id, then resumes properly.
            1 => {
                ctl.send(1300, resume(id, 100));
                ctl.send(1400 + id, resume(id, 200 + id));
            }
            2 => ctl.send(
                1000,
                CommandKind::StopVoice {
                    voice: VoiceId(id),
                    fade: Fade::new(300, Curve::Linear),
                },
            ),
            // Resumes inside its own declick tail.
            _ => ctl.send(300 + id * 11 + 50, resume(id, 300 + id)),
        }
    }
    let (_keep_open, starving) = open_source(1000, &[0.1; 200]);
    start(&mut ctl, 0, 50, starving, 1);
    ctl.send(400, pause(50));
    ctl.send(800, resume(50, 51));
    let (_keep_open2, rx) = open_source(1000, &[0.1; 200]);
    start(&mut ctl, 10, 60, rx, 1);
    ctl.send(10, pause(60));
    ctl.send(10, resume(60, 61));

    let mut out = vec![0.0; 4 * 8000];
    no_alloc(|| r.render_into(&mut out, &[1, 64, 333, 7, 256, 128]));

    assert!(out.iter().all(|s| s.is_finite()));
    let ev = events(&mut ctl);
    let finished = ev
        .iter()
        .filter(|e| matches!(e, Event::VoiceFinished { .. }))
        .count();
    assert_eq!(finished, 32);
    assert!(ev.contains(&Event::VoiceRejected {
        voice: VoiceId(100),
        at: 1300,
        reason: RejectReason::DuplicateId,
    }));
    assert_eq!(ctl.collect_returns(), 32);
    assert_eq!(ctl.faults(), 0);
    assert_eq!(ctl.leaked_returns(), 0);
    assert_eq!(ctl.dropped_events(), 0);
}

#[test]
fn underrun_outputs_silence_reports_and_recovers() {
    let (mut ctl, mut r) = setup(config(1));
    let (mut tx, rx) = open_source(1000, &[1.0; 100]);
    start(&mut ctl, 0, 1, rx, 1);
    let mut out = vec![0.0; 300];
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert!(out[..100].iter().all(|s| *s == 1.0));
    assert!(out[100..].iter().all(|s| *s == 0.0));
    assert_eq!(
        events(&mut ctl),
        [Event::Underrun {
            voice: VoiceId(1),
            at: 100
        }]
    );
    assert_eq!(ctl.underrun_frames(), 200);

    // The disk thread catches up: playback resumes (the episode's end says by how much the
    // voice is late), then a new episode is reported.
    tx.push_entire_slice(&[1.0; 100]).unwrap();
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert!(out[..100].iter().all(|s| *s == 1.0));
    assert!(out[100..].iter().all(|s| *s == 0.0));
    assert_eq!(
        events(&mut ctl),
        [
            Event::UnderrunEnded {
                voice: VoiceId(1),
                at: 300,
                frames: 200
            },
            Event::Underrun {
                voice: VoiceId(1),
                at: 400
            }
        ]
    );

    // End of stream: the voice finishes cleanly and its start comes back.
    drop(tx);
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert_eq!(
        events(&mut ctl),
        [Event::VoiceFinished {
            voice: VoiceId(1),
            at: 600,
            reason: FinishReason::EndOfStream
        }]
    );
    assert_eq!(ctl.collect_returns(), 1);
}

#[test]
fn rejected_starts_report_and_return_their_source() {
    let cfg = MixerConfig {
        max_voices: 2,
        max_voice_channels: 2,
        ..config(2)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 1, source(&[1.0; 2000]), 1);
    start(&mut ctl, 0, 1, source(&[1.0; 2000]), 1);
    start(&mut ctl, 0, 2, source(&[1.0; 2000]), 1);
    start(&mut ctl, 0, 3, source(&[1.0; 2000]), 1);
    start(&mut ctl, 10, 4, source(&[1.0; 2000]), 0);
    start(&mut ctl, 10, 5, source(&[1.0; 2000]), 3);
    let mut short = voice(&ctl, 6, source(&[1.0; 2000]), 1);
    short.crosspoints.pop();
    send_start(&mut ctl, 10, short);
    let mut out = vec![0.0; 2 * 100];
    no_alloc(|| r.render_into(&mut out, &[32]));
    let rejected = |voice, at, reason| Event::VoiceRejected {
        voice: VoiceId(voice),
        at,
        reason,
    };
    assert_eq!(
        events(&mut ctl),
        [
            rejected(1, 0, RejectReason::DuplicateId),
            rejected(3, 0, RejectReason::PoolFull),
            rejected(4, 10, RejectReason::BadChannelCount),
            rejected(5, 10, RejectReason::BadChannelCount),
            rejected(6, 10, RejectReason::BadRouting),
        ]
    );
    assert_eq!(ctl.collect_returns(), 5);
    // The two accepted voices play.
    assert_eq!(out[50 * 2], 2.0);
}

#[test]
fn commands_for_unknown_voices_or_indices_are_ignored() {
    let (mut ctl, mut r) = setup(config(2));
    start(&mut ctl, 0, 1, source(&[1.0; 2000]), 1);
    let bad_xp = GainTarget::Crosspoint {
        input: 5,
        output: 0,
    };
    let ramp = |voice, target| CommandKind::Ramp {
        voice: VoiceId(voice),
        target,
        gain: 1.0,
        fade: Fade::NONE,
    };
    let cmds = [
        CommandKind::StopVoice {
            voice: VoiceId(9),
            fade: Fade::NONE,
        },
        ramp(9, GainTarget::Master),
        ramp(1, bad_xp),
        ramp(1, GainTarget::CueOutput(99)),
        CommandKind::SetPatchRouting {
            patch: 0,
            cue_output: 99,
            device_output: 0,
            gain: 1.0,
        },
        CommandKind::SetPatchRouting {
            patch: 99,
            cue_output: 0,
            device_output: 1,
            gain: 1.0,
        },
    ];
    for c in cmds {
        ctl.send(0, c);
    }
    let mut out = vec![0.0; 2 * 100];
    no_alloc(|| r.render_into(&mut out, &[16]));
    assert!(channel(&out, 2, 0).iter().all(|s| *s == 1.0));
    assert!(channel(&out, 2, 1).iter().all(|s| *s == 0.0));
    assert!(events(&mut ctl).is_empty());
}

#[test]
fn full_event_queue_drops_and_counts_without_allocating() {
    let cfg = MixerConfig {
        max_voices: 1,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 0, source(&[1.0; 4000]), 1);
    let mut out = vec![0.0; 64];
    for round in 0..2 {
        for i in 0..1000 {
            start(&mut ctl, 0, 1 + round * 1000 + i, source(&[1.0; 4]), 1);
        }
        no_alloc(|| r.render_into(&mut out, &[64]));
        assert!(
            out.iter().all(|s| *s == 1.0),
            "the playing voice is unaffected"
        );
    }
    // 2000 rejections, as many as fit in the event queue kept.
    assert_eq!(ctl.dropped_events(), 2000 - EVENT_CAPACITY as u64);
    assert_eq!(events(&mut ctl).len(), EVENT_CAPACITY);
    assert_eq!(ctl.leaked_returns(), 0);
}

/// The end of an underrun met with a full event queue is not lost: it is told once the queue
/// has room, with every frame the voice has missed by then.
#[test]
fn an_underruns_end_met_by_a_full_event_queue_is_told_once_there_is_room() {
    let cfg = MixerConfig {
        max_voices: 1,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    let (mut tx, rx) = open_source(1000, &[1.0; 100]);
    start(&mut ctl, 0, 1, rx, 1);
    let mut out = vec![0.0; 300];
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert!(matches!(
        events(&mut ctl).as_slice(),
        [Event::Underrun { at: 100, .. }]
    ));
    let mut out = vec![0.0; 64];
    // Rejected starts, more than one block's commands: some a block before, still starved.
    for i in 0..500 {
        start(&mut ctl, 300, 2 + i, source(&[1.0; 4]), 1);
    }
    no_alloc(|| r.render_into(&mut out, &[64]));
    // The disk catches up in the block whose rejected starts fill the queue.
    tx.push_entire_slice(&[1.0; 500]).unwrap();
    for i in 0..1000 {
        start(&mut ctl, 364, 1000 + i, source(&[1.0; 4]), 1);
    }
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert!(out.iter().all(|s| *s == 1.0), "the voice plays on");
    // The rejections fill the queue: the underrun's end found no room.
    let dropped = ctl.dropped_events();
    assert!(dropped > 0);
    let first = events(&mut ctl);
    assert_eq!(first.len(), EVENT_CAPACITY);
    assert!(
        first
            .iter()
            .all(|e| matches!(e, Event::VoiceRejected { .. }))
    );
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert_eq!(
        events(&mut ctl),
        [Event::UnderrunEnded {
            voice: VoiceId(1),
            at: 428,
            frames: 264
        }]
    );
    // Told once, and the retry was not counted as another drop.
    no_alloc(|| r.render_into(&mut out, &[64]));
    assert!(events(&mut ctl).is_empty());
    assert_eq!(ctl.dropped_events(), dropped);
}

#[test]
fn full_pending_set_is_reported_and_nothing_is_lost() {
    let cfg = MixerConfig {
        lookahead_ms: 60_000,
        ..config(1)
    };
    let (mut ctl, mut r) = setup(cfg);
    start(&mut ctl, 0, 1, source(&vec![1.0; 40_000]), 1);
    let n = PENDING_CAPACITY + 1500;
    for i in 0..n as u64 {
        // Gains climb to 0.5 at the last one, so the output shows every command arrived in order.
        let gain = if i + 1 == n as u64 { 0.5 } else { 0.9 };
        ctl.send(5000 + i, CommandKind::SetMaster { gain });
    }
    let mut out = vec![0.0; 256];
    let mut seen_full = false;
    for _ in 0..80 {
        ctl.pump();
        no_alloc(|| r.render_into(&mut out, &[256]));
        seen_full |= events(&mut ctl)
            .iter()
            .any(|e| matches!(e, Event::PendingFull { .. }));
    }
    assert!(seen_full);
    assert!(ctl.pending_full_blocks() > 0);
    assert_eq!(ctl.held(), 0);
    assert!(
        (out[255] - 0.5).abs() < 1e-6,
        "the last command was applied"
    );
}

/// #377: a ramp set behind a full pending set waits in the queue, whole: it applies late, never
/// to some gains first.
#[test]
fn a_ramp_set_behind_a_full_pending_set_applies_whole() {
    let cfg = MixerConfig {
        lookahead_ms: 60_000,
        ..config(2)
    };
    let (mut ctl, mut r) = setup(cfg);
    let mut v = voice(&ctl, 1, source(&vec![1.0; 40_000]), 1);
    v.set_crosspoint(0, 1, 1.0);
    send_start(&mut ctl, 0, v);
    let n = (PENDING_CAPACITY + 1500) as u64;
    for i in 0..n {
        ctl.send(5000 + i, CommandKind::SetMaster { gain: 1.0 });
    }
    let crosspoint = |output| GainTarget::Crosspoint { input: 0, output };
    ctl.send(
        5000 + n,
        CommandKind::RampSet {
            voice: VoiceId(1),
            gains: vec![(crosspoint(0), 0.5), (crosspoint(1), 0.5)].into(),
            fade: Fade::NONE,
        },
    );
    let mut out = vec![0.0; 2 * 256];
    let mut last = 0.0;
    for _ in 0..80 {
        ctl.pump();
        no_alloc(|| r.render_into(&mut out, &[256]));
        assert!(out.chunks(2).all(|f| f[0] == f[1]), "half an edit: {out:?}");
        last = out[510];
    }
    assert!(ctl.pending_full_blocks() > 0);
    assert_eq!(ctl.held(), 0);
    assert!((last - 0.5).abs() < 1e-6, "the edit arrived: {last}");
}

/// #377: applying a ramp set allocates and frees nothing: its list goes back to the control
/// thread whether it applied, named gains the voice lacks, or found no voice. Dated on the
/// voice's start sample, it is in force from the first sample heard.
#[test]
fn ramp_sets_allocate_nothing_and_every_list_goes_back() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 64, 1, source(&[1.0; 2000]), 1);
    let set = |voice, gains: Vec<(GainTarget, f32)>| CommandKind::RampSet {
        voice: VoiceId(voice),
        gains: gains.into(),
        fade: Fade::NONE,
    };
    let bad = GainTarget::Crosspoint {
        input: 5,
        output: 0,
    };
    let master = GainTarget::Master;
    ctl.send(
        64,
        set(1, vec![(bad, 1.0), (master, f32::NAN), (master, 0.5)]),
    );
    ctl.send(64, set(9, vec![(master, 0.25), (master, 0.25)]));
    ctl.send(64, set(1, vec![(GainTarget::CueOutput(99), 0.25); 2]));
    let mut out = vec![0.0; 200];
    no_alloc(|| r.render_into(&mut out, &[16]));
    assert!(out[..64].iter().all(|s| *s == 0.0));
    assert!(out[64..].iter().all(|s| *s == 0.5), "{out:?}");
    assert_eq!(ctl.collect_returns(), 3);
    assert_eq!(ctl.leaked_returns(), 0);
    assert!(events(&mut ctl).is_empty());
}

/// a full burst of 1024 equal-time commands lands in one block without allocating,
/// and every one of them applies (the last, in send order, sets the final gain).
#[test]
fn a_full_command_burst_applies_in_one_block_without_allocating() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, source(&vec![1.0; 4000]), 1);
    let n = openlab_audio::COMMAND_CAPACITY - 1;
    for i in 0..n {
        let gain = if i + 1 == n { 0.25 } else { 0.5 };
        ctl.send(64, CommandKind::SetMaster { gain });
    }
    assert_eq!(ctl.held(), 0, "the whole burst fits in the queue");
    let mut out = vec![0.0; 512];
    no_alloc(|| r.render_into(&mut out, &[512]));
    assert!(out[..64].iter().all(|s| *s == 1.0));
    assert!((out[64 + 240] - 0.25).abs() < 1e-6);
    assert_eq!(ctl.pending_full_blocks(), 0);
}

/// The widest mixer (128 cue outputs, 64 device outputs) allocates nothing on any of its wide
/// paths: starts at every width (a slot reused by a narrower voice), a ramp set of every gain
/// of a 64-channel voice ([`MAX_RAMP_SET`]), a narrow voice widened by a ramp, patch routing in
/// rows no voice uses, moves between patches, pause and resume, and meter reads.
#[test]
fn no_allocation_on_the_128_cue_output_paths() {
    let cfg = MixerConfig {
        output_channels: 64,
        cue_outputs: 128,
        max_voice_channels: 64,
        max_block_frames: 256,
        max_voices: 8,
        patches: 4,
        ..MixerConfig::default()
    };
    let (mut ctl, mut r) = setup(cfg);
    let wide: Vec<f32> = vec![0.01; 64 * 3000];
    for id in 0..8u64 {
        let width = [128, 2, 64, 1][id as usize % 4];
        let mut v = VoiceStart::new(VoiceId(id), source(&wide), 64, width);
        v.crosspoints.fill(0.25);
        v.patch = (id % 4) as u16;
        if id % 2 == 0 {
            v.play_frames = Some(400);
        }
        send_start(&mut ctl, id, v);
    }
    // Slots freed early are reused by narrow voices.
    for id in 0..4u64 {
        let v = VoiceStart::new(VoiceId(100 + id), source(&wide), 64, 2);
        send_start(&mut ctl, 600 + id, v);
    }
    let mut every: Vec<(GainTarget, f32)> = vec![(GainTarget::Master, 0.5)];
    every.extend((0..128).map(|o| (GainTarget::CueOutput(o), 0.5)));
    every.extend((0..64).flat_map(|i| {
        (0..128).map(move |o| {
            (
                GainTarget::Crosspoint {
                    input: i,
                    output: o,
                },
                0.125,
            )
        })
    }));
    assert_eq!(every.len(), MAX_RAMP_SET);
    ctl.send(
        700,
        CommandKind::RampSet {
            voice: VoiceId(101),
            gains: every.into(),
            fade: Fade::new(64, Curve::EqualPower),
        },
    );
    ctl.send(
        720,
        CommandKind::Ramp {
            voice: VoiceId(103),
            target: GainTarget::CueOutput(127),
            gain: 0.5,
            fade: Fade::NONE,
        },
    );
    // A duck on the 128-output voices.
    for id in [0u64, 4] {
        ctl.send(
            100,
            CommandKind::Ramp {
                voice: VoiceId(id),
                target: GainTarget::Duck,
                gain: 0.25,
                fade: Fade::new(200, Curve::Linear),
            },
        );
    }
    for (row, dev) in [(127u16, 63u16), (90, 5), (3, 3)] {
        ctl.send(
            730,
            CommandKind::SetPatchRouting {
                patch: 1,
                cue_output: row,
                device_output: dev,
                gain: 0.75,
            },
        );
    }
    ctl.send(750, CommandKind::SnapPatch { patch: 2 });
    for (id, to) in [(1u64, 2u16), (101, 3), (103, 0)] {
        ctl.send(
            800,
            CommandKind::MoveVoice {
                voice: VoiceId(id),
                patch: to,
            },
        );
    }
    ctl.send(900, CommandKind::PauseVoice { voice: VoiceId(3) });
    ctl.send(
        1000,
        CommandKind::ResumeVoice {
            voice: VoiceId(3),
            new_id: VoiceId(33),
        },
    );
    let cap = ctl.voice_meter_capacity();
    let (mut ids, mut peaks, mut outs) = (vec![VoiceId(0); cap], vec![0.0; cap * 128], [0.0; 64]);
    let mut out = vec![0.0; 64 * 300];
    for _ in 0..6 {
        ctl.pump();
        no_alloc(|| {
            r.render_into(&mut out, &[1, 64, 7, 228]);
            ctl.read_output_meters_into(&mut outs);
            ctl.read_voice_meters_into(&mut ids, &mut peaks);
        });
        assert!(out.iter().all(|x| x.is_finite()));
    }
    assert!(
        events(&mut ctl)
            .iter()
            .all(|e| !matches!(e, Event::VoiceRejected { .. })),
        "every width started"
    );
    assert_eq!(ctl.faults(), 0);
    assert_eq!(ctl.leaked_returns(), 0);
}

/// Meters (AUD-19) on 64 voices × 2 cue outputs and 64 device outputs, and the patch bus meters:
/// publishing them in every block, voice ends, slot reuse, pause and re-keying resume, xrun notes, and reading them into
/// caller buffers all run without allocating.
#[test]
fn no_allocation_with_meters_active_on_64_voices() {
    let cfg = MixerConfig {
        output_channels: 64,
        max_block_frames: 256,
        max_voices: 64,
        ..MixerConfig::default()
    };
    let (mut ctl, mut r) = setup(cfg);
    let stereo: Vec<f32> = (0..4000)
        .flat_map(|i| [i as f32 * 1e-4, -(i as f32) * 1e-4])
        .collect();
    for id in 0..64u64 {
        let mut v = voice(&ctl, id, source(&stereo), 2);
        // Spread the voices over the device outputs through the patch.
        v.set_crosspoint(0, (id % 64) as usize, 1.0);
        if id % 4 == 0 {
            v.play_frames = Some(500 + id * 10);
        }
        send_start(&mut ctl, id, v);
    }
    // Reuse the slots of the voices that end early.
    for id in 0..16u64 {
        start(&mut ctl, 2000 + id, 100 + id, source(&stereo), 2);
    }
    for id in (1..64u64).step_by(4) {
        ctl.send(1000, CommandKind::PauseVoice { voice: VoiceId(id) });
        ctl.send(
            1500,
            CommandKind::ResumeVoice {
                voice: VoiceId(id),
                new_id: VoiceId(1000 + id),
            },
        );
    }
    let cap = ctl.voice_meter_capacity();
    let (mut ids, mut peaks, mut outs) = (vec![VoiceId(0); cap], vec![0.0; cap * 64], [0.0; 64]);
    let mut bus = vec![0.0; 128];
    let mut out = vec![0.0; 64 * 300];
    let mut entries = 0;
    for _ in 0..12 {
        ctl.pump();
        no_alloc(|| {
            r.render_into(&mut out, &[1, 64, 7, 228]);
            r.inject_xruns(1);
            assert_eq!(ctl.read_output_meters_into(&mut outs), 64);
            entries += ctl.read_voice_meters_into(&mut ids, &mut peaks);
            assert_eq!(ctl.read_patch_meters_into(0, &mut bus), 128);
        });
        assert!(outs.iter().all(|p| p.is_finite()));
    }
    assert!(entries >= 64 * 12 - 64);
    assert_eq!(ctl.xruns(), 12);
    assert_eq!(ctl.faults(), 0);
    assert_eq!(ctl.leaked_returns(), 0);
}

#[test]
fn a_fader_drag_of_retargeted_short_ramps_allocates_nothing_and_never_jumps() {
    // a level edit on a playing cue is a 10 ms ramp from wherever the gain is; a drag
    // retargets one every few milliseconds, on the master, a cue output and a crosspoint.
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, source(&[1.0; 60_000]), 1);
    let ramp = |target, gain| CommandKind::Ramp {
        voice: VoiceId(1),
        target,
        gain,
        fade: Fade::new(480, Curve::Linear),
    };
    let xp = GainTarget::Crosspoint {
        input: 0,
        output: 0,
    };
    let mut out = Vec::new();
    let mut block = vec![0.0; 300];
    for k in 0..160u64 {
        let down = 1.0 - k as f32 / 200.0;
        let target = [GainTarget::Master, GainTarget::CueOutput(0), xp][(k % 3) as usize];
        ctl.send(k * 300, ramp(target, down));
        no_alloc(|| r.render_into(&mut block, &[64, 300]));
        out.extend_from_slice(&block);
    }
    assert!(out.iter().all(|s| s.is_finite()));
    let jump = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    assert!(jump < 1e-3, "{jump}");
    // Every ramp was carried out: the gains got down to where the drag left them.
    assert!(out[out.len() - 1] < 0.5, "{}", out[out.len() - 1]);
    assert_eq!(ctl.faults(), 0);
}

/// The duck stage ("duck or boost others"): a ramp of it multiplies the rest of the voice's gains
/// with no allocation and no jump; set on the start sample it is heard from the first sample; a
/// voice that reuses the slot starts with no duck.
#[test]
fn the_duck_stage_ramps_without_allocating_or_jumping_and_a_new_voice_starts_unducked() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, source(&[1.0; 20_000]), 1);
    let duck = |gain, frames| CommandKind::Ramp {
        voice: VoiceId(1),
        target: GainTarget::Duck,
        gain,
        fade: Fade::new(frames, Curve::Linear),
    };
    // The master moves at the same time: the two multiply.
    ctl.send(1000, duck(0.25, 1000));
    ctl.send(
        1500,
        CommandKind::Ramp {
            voice: VoiceId(1),
            target: GainTarget::Master,
            gain: 0.5,
            fade: Fade::new(1000, Curve::Linear),
        },
    );
    ctl.send(4000, duck(1.0, 1000));
    let mut out = vec![0.0; 6000];
    no_alloc(|| r.render_into(&mut out, &[64, 333, 1024, 7]));
    assert!(out.iter().all(|s| s.is_finite()));
    assert_eq!(out[999], 1.0, "nothing before the duck");
    // Half way in dB (-6 dB of -12), the master not moved yet.
    assert!((out[1500] - 0.5).abs() < 1e-3, "{}", out[1500]);
    assert!(
        (out[3000] - 0.125).abs() < 1e-4,
        "duck x master: {}",
        out[3000]
    );
    assert!(
        (out[5500] - 0.5).abs() < 1e-4,
        "back up, the master kept: {}",
        out[5500]
    );
    let jump = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0f32, f32::max);
    // The steepest the two ramps make it move together (0.75 and 0.5 over 1000 frames each),
    // nothing like a step.
    assert!(jump < 1.5e-3, "{jump}");
    // A voice ducked on its start sample is ducked from its first sample, and the next voice of
    // the slot plays with none.
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 2, source(&[1.0; 100]), 1);
    ctl.send(
        0,
        CommandKind::Ramp {
            voice: VoiceId(2),
            target: GainTarget::Duck,
            gain: 0.5,
            fade: Fade::NONE,
        },
    );
    let mut out = vec![0.0; 200];
    no_alloc(|| r.render_into(&mut out, &[200]));
    assert_eq!(out[0], 0.5);
    assert_eq!(out[99], 0.5);
    start(&mut ctl, 200, 3, source(&[1.0; 100]), 1);
    no_alloc(|| r.render_into(&mut out, &[200]));
    assert_eq!(out[0], 1.0, "a new voice starts with no duck");
    assert_eq!(ctl.faults(), 0);
}

/// `DuckCap`: a boost (duck above 1.0) never takes master × duck past the cap, also while the two
/// ramp in opposite directions (their product would bulge above both ends), and never lowers a
/// voice below its own master; without a boost it does nothing. No allocation.
#[test]
fn the_duck_cap_bounds_a_boost_while_master_and_duck_cross() {
    let (mut ctl, mut r) = setup(config(1));
    start(&mut ctl, 0, 1, source(&[1.0; 6000]), 1);
    let ramp = |at, target, gain, frames| {
        (
            at,
            CommandKind::Ramp {
                voice: VoiceId(1),
                target,
                gain,
                fade: Fade::new(frames, Curve::Linear),
            },
        )
    };
    let cap = 4.0;
    for (at, cmd) in [
        ramp(0, GainTarget::Master, 0.25, 0),
        ramp(0, GainTarget::DuckCap, cap, 0),
        ramp(0, GainTarget::Duck, 4.0, 0),
        // The cap comes down to 1.0 first (over the de-zipper: no step); then the master rises to
        // 1.0 while the boost comes down to none, 1.0 at both ends and above it between them
        // without the cap.
        ramp(500, GainTarget::DuckCap, 1.0, 0),
        ramp(1000, GainTarget::Master, 1.0, 1000),
        ramp(1000, GainTarget::Duck, 1.0, 1000),
    ] {
        ctl.send(at, cmd);
    }
    let mut out = vec![0.0; 3000];
    no_alloc(|| r.render_into(&mut out, &[64, 333, 1024]));
    assert!((out[500] - 1.0).abs() < 1e-6, "{}", out[500]);
    let peak = out[1000..].iter().copied().fold(0.0f32, f32::max);
    assert!(peak <= 1.0 + 1e-6, "{peak}");
    assert!((out[2500] - 1.0).abs() < 1e-6);
    assert_eq!(ctl.faults(), 0);
}

/// The rise and the fall of a playlist's blend: each on its curve to the sample, multiplied where
/// they overlap and with the master, never above 1.0, on curves of their own though four Fade cues
/// hold every slot the voice's gains share; without a jump where a curve is taken over by another;
/// a new voice of the slot has neither. No allocation.
#[test]
fn a_playlists_rise_and_fall_follow_their_curves_and_multiply_without_allocating() {
    let (mut ctl, mut r) = setup(config(1));
    let set = |target, gain, frames, curve| CommandKind::Ramp {
        voice: VoiceId(1),
        target,
        gain,
        fade: Fade::new(frames, curve),
    };
    start(&mut ctl, 0, 1, source(&[1.0; 9000]), 1);
    // From silence on the start sample; the fall comes before the rise is over.
    ctl.send(0, set(GainTarget::PlaylistRise, 0.0, 0, Curve::Linear));
    ctl.send(0, set(GainTarget::PlaylistRise, 5.0, 2000, Curve::SCurve));
    ctl.send(
        1000,
        set(GainTarget::PlaylistFall, 0.0, 2000, Curve::SCurve),
    );
    ctl.send(500, set(GainTarget::Master, 0.5, 0, Curve::Linear));
    let mut out = vec![0.0; 3500];
    no_alloc(|| r.render_into(&mut out, &[64, 333, 1024, 7]));
    assert_eq!(out[0], 0.0);
    let s = |t: f64| Curve::SCurve.shape(t);
    for (k, x) in out.iter().enumerate().skip(1000).take(2001) {
        let want = 0.5 * s(k as f64 / 2000.0) * (1.0 - s((k as f64 - 1000.0) / 2000.0));
        assert!((f64::from(*x) - want).abs() < 2e-6, "{k}: {x}");
    }
    assert!((out[1000] - 0.25).abs() < 1e-6, "half way: {}", out[1000]);
    assert!(out[3000..].iter().all(|x| *x == 0.0));

    // Its own curves beside those of four Fade cues, and a new one in the middle of another.
    let point = GainTarget::Crosspoint {
        input: 0,
        output: 0,
    };
    let four = [
        (GainTarget::Input(0), 0.999),
        (GainTarget::CueOutput(0), 0.999),
        (point, 0.999),
        (GainTarget::Master, 0.499),
    ];
    for (i, g) in four.into_iter().enumerate() {
        let shape = bent(0.2 + 0.15 * i as f64, ShapeDomain::Linear);
        ctl.send(3500, shaped(1, vec![g], 5000, shape));
    }
    let (up, down) = (
        bent(0.9, ShapeDomain::Linear),
        bent(0.7, ShapeDomain::Linear),
    );
    ctl.send(3500, set(GainTarget::PlaylistRise, 0.0, 0, Curve::Linear));
    ctl.send(3500, set(GainTarget::PlaylistFall, 1.0, 0, Curve::Linear));
    let rise = vec![(GainTarget::PlaylistRise, 1.0)];
    ctl.send(4000, shaped(1, rise, 1000, up));
    let fall = vec![(GainTarget::PlaylistRise, 0.0)];
    ctl.send(4400, shaped(1, fall, 1000, down));
    let mut out = vec![0.0; 2500];
    no_alloc(|| r.render_into(&mut out, &[16, 250]));
    assert_eq!(ctl.shapeless_ramps(), 0);
    let want = |k: u64| match k {
        ..=4400 => up.value(0.0, 1.0, k - 4000, 1000),
        _ => down.value(up.value(0.0, 1.0, 400, 1000), 0.0, k - 4400, 1000),
    };
    // The other gains come to about 0.5.
    for k in 4000..=5400 {
        let (got, want) = (out[k - 3500], 0.5 * want(k as u64));
        assert!((got - want).abs() < 3e-3, "frame {k}: {got}, not {want}");
    }

    // The next voice of the slot has neither.
    ctl.send(
        6000,
        CommandKind::StopVoice {
            voice: VoiceId(1),
            fade: Fade::NONE,
        },
    );
    start(&mut ctl, 6100, 2, source(&[1.0; 100]), 1);
    let mut out = vec![0.0; 300];
    no_alloc(|| r.render_into(&mut out, &[300]));
    assert!(out[100..200].iter().all(|x| *x == 1.0));
    assert_eq!((ctl.faults(), ctl.leaked_returns()), (0, 0));
}

/// A Fade cue curve with one control point at `(0.5, v)` on both sides (straight lines).
fn bent(v: f64, domain: ShapeDomain) -> FadeShape {
    bent_as(ShapeKind::Linear, v, domain)
}

/// As [`bent`], of `kind` (a custom one is QLab's smooth curve near its point).
#[allow(clippy::unwrap_used)]
fn bent_as(kind: ShapeKind, v: f64, domain: ShapeDomain) -> FadeShape {
    let up = ShapeSide::new(kind, 1.0, &[0.0, 0.5, 1.0], &[0.0, v, 1.0]);
    let down = ShapeSide::new(kind, 1.0, &[0.0, 0.5, 1.0], &[1.0, v, 0.0]);
    FadeShape::new(domain, -60.0, up.unwrap(), down.unwrap())
}

fn shaped(voice: u64, gains: Vec<(GainTarget, f32)>, frames: u64, shape: FadeShape) -> CommandKind {
    CommandKind::ShapedRamp(Box::new(ShapedRamp {
        voice: VoiceId(voice),
        gains: gains.into(),
        frames,
        shape,
    }))
}

/// A Fade cue's ramp follows its curve sample for sample without allocating, and its command
/// goes back to be freed. A voice keeps four curves at once: a fifth different one, while
/// all four are moving its gains, moves evenly and is counted; once they have ended, a new
/// curve takes a slot again.
#[test]
fn shaped_ramps_follow_their_curve_without_allocating_and_a_fifth_curve_is_counted() {
    let (mut ctl, mut r) = setup(config(2));
    start(&mut ctl, 0, 1, source(&[1.0; 2 * 4000]), 2);
    // A custom curve, so the audio thread runs its spline under the allocation check.
    let curve = bent_as(ShapeKind::Custom, 0.8, ShapeDomain::Decibel);
    ctl.send(64, shaped(1, vec![(GainTarget::Master, 0.0)], 640, curve));
    let mut out = vec![0.0; 2 * 800];
    no_alloc(|| r.render_into(&mut out, &[16]));
    let left = channel(&out, 2, 0);
    for k in 0..=640u64 {
        let want = curve.value(1.0, 0.0, k, 640);
        assert_eq!(left[64 + k as usize].to_bits(), want.to_bits(), "frame {k}");
    }
    assert_eq!(ctl.shapeless_ramps(), 0);
    let gains = [
        GainTarget::Master,
        GainTarget::CueOutput(0),
        GainTarget::CueOutput(1),
        GainTarget::Crosspoint {
            input: 0,
            output: 1,
        },
        GainTarget::Crosspoint {
            input: 1,
            output: 0,
        },
    ];
    for (i, g) in gains.iter().enumerate() {
        let shape = bent(0.1 + 0.15 * i as f64, ShapeDomain::Slider);
        ctl.send(800, shaped(1, vec![(*g, 0.5)], 1000, shape));
    }
    let mut out = vec![0.0; 2 * 2000];
    no_alloc(|| r.render_into(&mut out, &[16]));
    assert_eq!(ctl.shapeless_ramps(), 1);
    ctl.send(
        2800,
        shaped(
            1,
            vec![(GainTarget::Master, 1.0)],
            100,
            bent(0.9, ShapeDomain::Linear),
        ),
    );
    no_alloc(|| r.render_into(&mut out, &[16]));
    assert_eq!(ctl.shapeless_ramps(), 1);
    // Every command went back to be freed (the controller frees what it finds as it sends).
    ctl.collect_returns();
    assert_eq!(ctl.leaked_returns(), 0);
}

/// The live input path (AUD-20): the input callback filling a Mic voice's ring, the voice
/// playing, pausing and stopping, and its tap going back once it is gone, allocate nothing on
/// either audio thread.
#[test]
fn no_allocation_on_the_live_input_path() {
    let (mut host, taps) = openlab_audio::InputHost::new(2);
    let (mut ctl, mut r) = setup(config(2));
    taps.set_block(256);
    let rx = taps.tap(0, 2, 1.0).unwrap();
    let mut v = voice(&ctl, 1, rx, 2);
    v.play_frames = None;
    send_start(&mut ctl, 0, v);
    ctl.send(1024, CommandKind::PauseVoice { voice: VoiceId(1) });
    ctl.send(
        2048,
        CommandKind::ResumeVoice {
            voice: VoiceId(1),
            new_id: VoiceId(2),
        },
    );
    ctl.send(
        3072,
        CommandKind::StopVoice {
            voice: VoiceId(2),
            fade: Fade::new(64, Curve::Linear),
        },
    );
    let block = vec![0.5f32; 256 * 2];
    let mut out = vec![0.0f32; 256 * 2];
    for _ in 0..20 {
        no_alloc(|| {
            host.write(&block);
            r.render_into(&mut out, &[256]);
        });
    }
    // The voice's ring was freed on the control thread; its tap comes back on the next input
    // callback, without freeing there.
    while ctl.poll_event().is_some() {}
    no_alloc(|| host.write(&block));
    taps.collect();
    assert_eq!(taps.input_monitor().leaked_taps(), 0);
    assert_eq!(taps.monitor().alloc_violations(), 0);
}

/// Every way effects come, change, ring, are paused, moved, pushed out and go, on many voices at
/// once, each chain going on from the one before: nothing is allocated or freed in the callback, and
/// every box goes back.
#[test]
fn no_allocation_on_any_path_of_the_effects() {
    let (mut ctl, mut r) = setup(MixerConfig {
        max_voices: 12,
        ..config(2)
    });
    let all = EffectKind::ALL.map(EffectSpec::new);
    let sound = vec![0.2; 2 * 4000];
    let mut sent = 0;
    let mut follows = None;
    let mut out = vec![0.0; 2 * 500];
    let (mut back, mut most) = (0, 0);
    let mut render = |ctl: &mut MixerController, r: &mut OfflineRenderer| {
        ctl.pump();
        no_alloc(|| r.render_into(&mut out, &[256, 7, 64]));
        while let Some(e) = ctl.poll_event() {
            assert!(!matches!(e, Event::VoiceRejected { .. }), "{e:?}");
            back += usize::from(matches!(e, Event::VoiceFinished { .. }));
        }
    };
    for id in 0..24u64 {
        let voice = VoiceId(id);
        // Sent as the show goes on: all at once they would be over the budget.
        let at = id * 500;
        let mut v = common::voice(&ctl, id, source(&sound), 2);
        // Every fourth starts dry and gets its effects later.
        if id % 4 != 0 {
            v.effects = Some(admit(&mut ctl, 2, &all[..id as usize % 4]).unwrap());
            sent += 1;
        } else if id % 8 == 0 {
            // Waited for: they come in time, below.
            v.effects_within = 1000;
        }
        send_start(&mut ctl, at, v);
        let values = vec![
            EffectParam {
                effect: 0,
                param: 1,
                value: 3.0
            };
            20
        ]
        .into();
        ctl.send_effects(at + 200, EffectCommand::Set { voice, values });
        for k in 0..3 {
            let effects = (k != 1).then(|| {
                let mut fx = VoiceEffects::new(ctl.sample_rate(), 2, &all[1..3]).unwrap();
                if let Some(before) = follows.take() {
                    fx.follow(before, [Some(0); MAX_EFFECTS]);
                }
                let fx = ctl.admit_effects(fx, 0).unwrap();
                follows = Some(fx.state());
                fx
            });
            sent += usize::from(effects.is_some());
            ctl.send_effects(at + 300 + 50 * k, EffectCommand::Replace { voice, effects });
        }
        let off = EffectCommand::SetOn {
            voice,
            effect: 0,
            on: false,
        };
        ctl.send_effects(at + 900, off);
        ctl.send(at + 1000, CommandKind::MoveVoice { voice, patch: 1 });
        ctl.send(at + 1100, CommandKind::PauseVoice { voice });
        let new_id = voice;
        let fade = Fade::new(300, Curve::Linear);
        match id % 3 {
            0 => ctl.send(at + 1200, CommandKind::ResumeVoice { voice, new_id }),
            1 => ctl.send_effects(at + 1200, EffectCommand::Release { voice, fade }),
            _ => ctl.send(at + 1200, CommandKind::StopVoice { voice, fade }),
        }
        ctl.send_effects(at + 1300, EffectCommand::Release { voice, fade });
        // For a voice that rings, or is gone.
        let effects = Some(admit(&mut ctl, 2, &all[..1]).unwrap());
        sent += 1;
        ctl.send_effects(at + 1700, EffectCommand::Replace { voice, effects });
        render(&mut ctl, &mut r);
        most = most.max(ctl.ringing_voices().count());
    }
    for _ in 0..400 {
        render(&mut ctl, &mut r);
    }
    assert_eq!(back, 24);
    assert!(most > 2, "tails rang side by side: {most}");
    assert_eq!(ctl.ringing_voices().count(), 0);
    assert_eq!((ctl.faults(), ctl.leaked_returns()), (0, 0));
    // All of the budget is there again.
    ctl.collect_returns();
    assert_eq!(ctl.effects_cost(), 0, "after {sent} chains");
}

/// The same for the effects of outputs: put on, split off the matrix, changed, paired, silenced,
/// cleared, on two patches at a time.
#[test]
fn no_allocation_on_any_path_of_the_effects_of_outputs() {
    let (mut ctl, mut r) = setup(config(4));
    let all = EffectKind::ALL.map(EffectSpec::new);
    let mut out = vec![0.0; 4 * 500];
    let mut sounded = 0;
    for round in 0..60u64 {
        let at = round * 500;
        let patch = (round % 2) as u16;
        let mut v = common::voice(&ctl, round, source(&[0.2; 2 * 700]), 2);
        v.patch = patch;
        send_start(&mut ctl, at + 10, v);
        let first = (round % 3) as u16;
        for side in [OutputSide::Cue(first), OutputSide::Device(first)] {
            for pair in [false, true] {
                let output = OutputPlace { patch, side, pair };
                let effects = (round % 5 != 4 && (round % 2 == 0) == pair)
                    .then(|| admit(&mut ctl, output.channels(), &all[..2 + first as usize]))
                    .and_then(Result::ok);
                let replace = OutputCommand::Replace { output, effects };
                ctl.send_outputs(at + 50, replace);
                let param = EffectParam {
                    effect: 0,
                    param: 1,
                    value: 3.0,
                };
                let values = vec![param; 9].into();
                ctl.send_outputs(at + 100, OutputCommand::Set { output, values });
                let (effect, on) = (1, false);
                let off = OutputCommand::SetOn { output, effect, on };
                ctl.send_outputs(at + 200, off);
            }
        }
        ctl.send(
            at + 20,
            CommandKind::SplitOutput {
                patch,
                device_output: first,
                gain: 0.5,
            },
        );
        let own = CommandKind::SetPatchRouting {
            patch,
            cue_output: 4,
            device_output: first,
            gain: 0.7,
        };
        ctl.send(at + 30, own);
        if round % 7 == 3 {
            let fade = Fade::new(if round % 2 == 0 { 0 } else { 200 }, Curve::Linear);
            // Just after a pause, and stopped on the sample of the cut: before it, then after it.
            // Another was sent before the cut and starts after it.
            let mut late = common::voice(&ctl, 100 + round, source(&[0.2; 700]), 1);
            late.patch = patch;
            send_start(&mut ctl, at + 310, late);
            let voice = VoiceId(round);
            let stop = || CommandKind::StopVoice { voice, fade };
            ctl.send(at + 290, CommandKind::PauseVoice { voice });
            let show = (round % 2 == 0).then_some(0);
            if round % 4 < 2 {
                ctl.send(at + 300, stop());
            }
            let patch = (round % 3 == 0).then_some(patch);
            ctl.send(at + 300, CommandKind::SilenceOutputs { patch, show, fade });
            ctl.send(at + 300, stop());
            // Something new in a panic's fade: what fades leaves the effects early.
            let mut new = common::voice(&ctl, 200 + round, source(&[0.2; 700]), 1);
            new.patch = (round % 2) as u16;
            send_start(&mut ctl, at + 350, new);
        }
        if round % 11 == 10 {
            ctl.send(at + 400, CommandKind::ClearOutputs { patch });
        }
        ctl.pump();
        no_alloc(|| r.render_into(&mut out, &[256, 7, 64]));
        assert!(out.iter().all(|x| x.is_finite()));
        sounded += u32::from(ctl.sounding_patches() != 0);
        assert!(ctl.poll_effect_event().is_none());
    }
    assert!(sounded > 40, "{sounded}");
    for patch in [0, 1] {
        ctl.send(30_000, CommandKind::ClearOutputs { patch });
    }
    no_alloc(|| r.render_into(&mut out, &[]));
    ctl.collect_returns();
    assert_eq!((ctl.faults(), ctl.leaked_returns()), (0, 0));
    assert_eq!((ctl.effects_cost(), ctl.sounding_patches()), (0, 0));
}
