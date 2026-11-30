// SPDX-License-Identifier: GPL-3.0-or-later
// Helpers outside #[test] fns are test code too; clippy's in-test allowances miss them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Slice tables on mixer voices (AUD-11, AUD-12, CT-16) without disk threads: the ring is filled
//! by hand with the plan unrolled, exactly as a disk stream would fill it. Loop and slice events
//! land on exact samples, the integrated fade-out ends on the last played frame, devamp stop
//! leaves at the end of the current play, and a devamp the voice cannot carry out is reported.
//! Every render runs with allocation forbidden.

mod common;

use common::media::marker;
use common::*;
use openlab_audio::{
    CommandKind, Curve, Event, Fade, FinishReason, MAX_SLICES, MixerController, OfflineRenderer,
    Plays, Refade, RejectReason, Slice, VoiceId, plan, total_frames,
};

const ID: VoiceId = VoiceId(1);
/// Varying block sizes, so boundaries fall at every position within a block.
const BLOCKS: &[usize] = &[64, 1, 200, 37];

fn render(r: &mut OfflineRenderer, frames: usize) -> Vec<f32> {
    let mut out = vec![0.0; frames];
    no_alloc(|| r.render_into(&mut out, BLOCKS));
    out
}

/// The frames a disk stream would write for a finite table (file frame `i` holds `marker(i)`).
fn unrolled(slices: &[Slice]) -> Vec<f32> {
    let mut v = Vec::new();
    for s in slices {
        let Plays::Times(n) = s.plays else {
            panic!("finite tables only")
        };
        for _ in 0..n {
            v.extend((s.start..s.start + s.frames).map(marker));
        }
    }
    v
}

/// Starts a mono voice at `at` playing `ring` with slice table `slices`.
fn start_sliced(
    ctl: &mut MixerController,
    at: u64,
    ring: &[f32],
    slices: Vec<Slice>,
    fade_out: Fade,
) {
    let mut v = voice(ctl, ID.0, source(ring), 1);
    v.slices = slices;
    v.fade_out = fade_out;
    send_start(ctl, at, v);
}

fn looped(at: u64, slice: u32, count: u64) -> Event {
    Event::LoopReached {
        voice: ID,
        at,
        slice,
        count,
    }
}

fn slice_ended(at: u64, slice: u32) -> Event {
    Event::SliceEnded {
        voice: ID,
        at,
        slice,
    }
}

fn finished(at: u64) -> Event {
    Event::VoiceFinished {
        voice: ID,
        at,
        reason: FinishReason::OutPoint,
    }
}

#[test]
fn finite_loops_play_in_order_with_events_on_exact_samples() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(
        0..300,
        &[100, 200],
        &[Plays::Times(1), Plays::Times(3), Plays::Times(2)],
        0,
    )
    .unwrap();
    assert_eq!(total_frames(&slices), Some(600));
    let ring = unrolled(&slices);
    start_sliced(&mut ctl, 7, &ring, slices, Fade::NONE);
    let out = render(&mut r, 700);
    assert!(out[..7].iter().all(|&s| s == 0.0));
    assert_eq!(&out[7..607], &ring[..]);
    assert!(out[607..].iter().all(|&s| s == 0.0));
    assert_eq!(
        events(&mut ctl),
        vec![
            slice_ended(107, 0),
            looped(207, 1, 1),
            looped(307, 1, 2),
            slice_ended(407, 1),
            looped(507, 2, 1),
            slice_ended(607, 2),
            finished(607),
        ]
    );
}

#[test]
fn integrated_fade_out_ends_on_the_last_frame_of_a_looped_plan() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(0..300, &[100], &[Plays::Times(4), Plays::Times(1)], 0).unwrap();
    // Constant source, so the output is the envelope. The fade crosses the last slice boundary.
    let ring = vec![0.5; 600];
    start_sliced(&mut ctl, 0, &ring, slices, Fade::new(250, Curve::Linear));
    let out = render(&mut r, 650);
    // Frame L − 1 − N is the last at full level; the last played frame is exactly silent.
    assert_eq!(out[600 - 1 - 250], 0.5);
    assert!(out[..349].iter().all(|&s| s == 0.5));
    assert_eq!(out[599], 0.0);
    assert!((out[600 - 1 - 125] - 0.25).abs() < 1e-6);
    assert!(out[349..600].windows(2).all(|w| w[1] <= w[0]));
    assert!(out[600..].iter().all(|&s| s == 0.0));
}

#[test]
fn infinite_loop_has_no_fade_out_and_devamp_stop_ends_it_at_the_play_end() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(
        0..300,
        &[100, 200],
        &[Plays::Times(1), Plays::Infinite, Plays::Times(1)],
        0,
    )
    .unwrap();
    // Intro, then plays of the loop as a disk stream would unroll them.
    let mut ring: Vec<f32> = (0..100).map(marker).collect();
    for _ in 0..20 {
        ring.extend((100..200).map(marker));
    }
    start_sliced(&mut ctl, 0, &ring, slices, Fade::new(50, Curve::Linear));
    let mut out = render(&mut r, 750);
    ctl.send(
        750,
        CommandKind::Devamp {
            voice: ID,
            stop: true,
        },
    );
    out.extend(render(&mut r, 500));
    // Untouched by the fade-out (its end is unknown) and cut at the end of the play under way.
    assert_eq!(&out[..800], &ring[..800]);
    assert!(out[800..].iter().all(|&s| s == 0.0));
    let ev = events(&mut ctl);
    assert_eq!(
        &ev[ev.len() - 4..],
        &[
            looped(700, 1, 6),
            Event::DevampScheduled { voice: ID, at: 800 },
            slice_ended(800, 1),
            finished(800),
        ]
    );
}

#[test]
fn devamp_on_a_boundary_sample_leaves_at_the_end_of_the_play_starting_there() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(0..200, &[100], &[Plays::Times(1), Plays::Infinite], 0).unwrap();
    let mut ring: Vec<f32> = (0..100).map(marker).collect();
    for _ in 0..10 {
        ring.extend((100..200).map(marker));
    }
    start_sliced(&mut ctl, 0, &ring, slices, Fade::NONE);
    ctl.send(
        300,
        CommandKind::Devamp {
            voice: ID,
            stop: true,
        },
    );
    let out = render(&mut r, 600);
    assert_eq!(&out[..400], &ring[..400]);
    assert!(out[400..].iter().all(|&s| s == 0.0));
    let ev = events(&mut ctl);
    assert!(
        ev.contains(&Event::DevampScheduled { voice: ID, at: 400 }),
        "{ev:?}"
    );
    assert!(ev.contains(&finished(400)));
}

#[test]
fn devamp_continue_in_the_last_play_of_a_finite_loop_needs_no_stream() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(
        0..300,
        &[100, 200],
        &[Plays::Times(1), Plays::Times(2), Plays::Times(1)],
        0,
    )
    .unwrap();
    let ring = unrolled(&slices);
    start_sliced(&mut ctl, 0, &ring, slices, Fade::NONE);
    // In the second (last) play of slice 1: the ring already continues with slice 2.
    ctl.send(
        250,
        CommandKind::Devamp {
            voice: ID,
            stop: false,
        },
    );
    let out = render(&mut r, 500);
    assert_eq!(&out[..400], &ring[..]);
    let ev = events(&mut ctl);
    assert!(
        ev.contains(&Event::DevampScheduled { voice: ID, at: 300 }),
        "{ev:?}"
    );
    assert!(ev.contains(&slice_ended(300, 1)));
    assert!(ev.contains(&finished(400)));
}

#[test]
fn devamps_the_voice_cannot_carry_out_are_reported_and_change_nothing() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(0..200, &[100], &[Plays::Times(1), Plays::Times(5)], 0).unwrap();
    let ring = unrolled(&slices);
    start_sliced(&mut ctl, 0, &ring, slices, Fade::NONE);
    // A voice without a slice table.
    let other: Vec<f32> = (0..50).map(marker).collect();
    start(&mut ctl, 0, 2, source(&other), 1);
    // Leaving a loop with plays still to come needs a disk stream to cut them.
    ctl.send(
        150,
        CommandKind::Devamp {
            voice: ID,
            stop: false,
        },
    );
    ctl.send(
        10,
        CommandKind::Devamp {
            voice: VoiceId(2),
            stop: true,
        },
    );
    let out = render(&mut r, 700);
    let mixed: Vec<f32> = (0..600)
        .map(|i| ring[i] + other.get(i).copied().unwrap_or(0.0))
        .collect();
    assert_eq!(&out[..600], &mixed[..]);
    let ev = events(&mut ctl);
    assert!(
        ev.contains(&Event::DevampIgnored { voice: ID, at: 150 }),
        "{ev:?}"
    );
    assert!(ev.contains(&Event::DevampIgnored {
        voice: VoiceId(2),
        at: 10
    }));
    assert!(ev.contains(&finished(600)));
    // A voice that is not playing (never started, or already ended at 600).
    let devamp = |voice| CommandKind::Devamp { voice, stop: true };
    ctl.send(705, devamp(VoiceId(9)));
    ctl.send(710, devamp(ID));
    render(&mut r, 64);
    let ev = events(&mut ctl);
    assert!(
        ev.contains(&Event::DevampIgnored {
            voice: VoiceId(9),
            at: 705
        }),
        "{ev:?}"
    );
    assert!(
        ev.contains(&Event::DevampIgnored { voice: ID, at: 710 }),
        "{ev:?}"
    );
}

/// The same devamp again is answered again (the cue engine re-sends a pending one after a
/// resume); one with the other `stop` is reported as ignored. Playback follows the first.
#[test]
fn a_second_devamp_while_one_is_armed_is_answered_or_ignored() {
    let (mut ctl, mut r) = setup(config(1));
    let slices = plan(0..200, &[100], &[Plays::Times(1), Plays::Infinite], 0).unwrap();
    let mut ring: Vec<f32> = (0..100).map(marker).collect();
    for _ in 0..5 {
        ring.extend((100..200).map(marker));
    }
    start_sliced(&mut ctl, 0, &ring, slices, Fade::NONE);
    for (at, stop) in [(120, true), (150, true), (160, false)] {
        ctl.send(at, CommandKind::Devamp { voice: ID, stop });
    }
    let out = render(&mut r, 400);
    assert!(out[200..].iter().all(|&s| s == 0.0));
    let ev = events(&mut ctl);
    let scheduled = Event::DevampScheduled { voice: ID, at: 200 };
    assert_eq!(ev.iter().filter(|e| **e == scheduled).count(), 2, "{ev:?}");
    assert!(
        ev.contains(&Event::DevampIgnored { voice: ID, at: 160 }),
        "{ev:?}"
    );
    assert!(ev.contains(&finished(200)));
}

#[test]
fn bad_slice_tables_are_rejected() {
    let (mut ctl, mut r) = setup(config(1));
    let one = |frames, plays| Slice {
        index: 0,
        start: 0,
        frames,
        plays,
    };
    let cases: Vec<(Vec<Slice>, Option<u64>)> = vec![
        (vec![one(10, Plays::Times(1))], Some(10)),
        // Given a skip below: the table carries its own start.
        (vec![one(10, Plays::Times(1))], None),
        (vec![one(0, Plays::Times(1))], None),
        (vec![one(10, Plays::Times(0))], None),
        (vec![one(10, Plays::Times(1)); MAX_SLICES + 1], None),
    ];
    let n = cases.len() as u64;
    for (i, (slices, play_frames)) in cases.into_iter().enumerate() {
        let mut v = voice(&ctl, i as u64 + 1, source(&[0.5; 10]), 1);
        v.slices = slices;
        v.play_frames = play_frames;
        if i == 1 {
            v.skip_frames = 3;
        }
        send_start(&mut ctl, 0, v);
    }
    let out = render(&mut r, 64);
    assert!(out.iter().all(|&s| s == 0.0));
    let rejected: Vec<u64> = events(&mut ctl)
        .into_iter()
        .filter_map(|e| match e {
            Event::VoiceRejected {
                voice,
                reason: RejectReason::BadSlices,
                ..
            } => Some(voice.0),
            _ => None,
        })
        .collect();
    assert_eq!(rejected, (1..=n).collect::<Vec<_>>());
}

fn end_at(ctl: &mut MixerController, at: u64, entry: usize, frames: u64) {
    ctl.send(
        at,
        CommandKind::EndAt {
            voice: ID,
            entry,
            frames,
        },
    );
}

/// A paused voice whose end moves: the new end holds on the resume. Ahead of where it paused,
/// it plays on from there to the new end; behind it, it ends on the resume sample.
#[test]
fn an_end_moved_while_paused_holds_on_the_resume() {
    for (frames, ends) in [(1_600u64, 2_600u64), (800, 2_000)] {
        let (mut ctl, mut r) = setup(config(1));
        let slices = vec![Slice {
            index: 0,
            start: 0,
            frames: 5_000,
            plays: Plays::Times(1),
        }];
        let ring = unrolled(&slices);
        start_sliced(&mut ctl, 0, &ring, slices, Fade::NONE);
        ctl.send(1_000, CommandKind::PauseVoice { voice: ID });
        end_at(&mut ctl, 1_500, 0, frames);
        let resumed = VoiceId(2);
        ctl.send(
            2_000,
            CommandKind::ResumeVoice {
                voice: ID,
                new_id: resumed,
            },
        );
        let out = render(&mut r, 6_000);
        // Past the resume's declick, the frames after the pause point up to the new end.
        let heard = ends.saturating_sub(2_300) as usize;
        let want: Vec<f32> = (1_300..1_300 + heard as u64).map(marker).collect();
        assert_eq!(&out[2_300..2_300 + heard], &want[..], "end {frames}");
        assert!(
            out[ends as usize..].iter().all(|&s| s == 0.0),
            "end {frames}"
        );
        let ev = events(&mut ctl);
        assert_eq!(
            ev.last(),
            Some(&Event::VoiceFinished {
                voice: resumed,
                at: ends,
                reason: FinishReason::OutPoint,
            }),
            "end {frames}: {ev:?}"
        );
    }
}

/// An end moved into or during the integrated fade-out: the fade goes on from the gain the
/// voice has, reaching silence exactly on the new last frame, so the gain never jumps.
#[test]
fn an_end_moved_into_the_fade_out_fades_on_from_where_it_is() {
    // (sample of the move, new end): before the fade-out starts, and inside it.
    for (at, end) in [(3_000u64, 3_500u64), (4_500, 4_700)] {
        let (mut ctl, mut r) = setup(config(1));
        let slices = vec![Slice {
            index: 0,
            start: 0,
            frames: 5_000,
            plays: Plays::Times(1),
        }];
        start_sliced(
            &mut ctl,
            0,
            &[0.5; 5_000],
            slices,
            Fade::new(1_000, Curve::Linear),
        );
        end_at(&mut ctl, at, 0, end);
        let out = render(&mut r, 6_000);
        let last = end as usize - 1;
        assert_eq!(out[last], 0.0, "move at {at}: last frame");
        assert!(out[last..].iter().all(|&s| s == 0.0));
        assert!(out[last - 1] > 0.0);
        // Never a step bigger than a linear fade from full level over what is left.
        let max_step = 0.5 / (end - at) as f32 * 1.01;
        for i in 0..last {
            let step = (out[i + 1] - out[i]).abs();
            assert!(step <= max_step, "move at {at}: step {step} at frame {i}");
        }
    }
}

/// What a voice's fade-out restart was reported as, from its `Event::Refaded`s in order.
fn refades(ev: &[Event]) -> Vec<(u64, Option<Refade>)> {
    ev.iter()
        .filter_map(|e| match *e {
            Event::Refaded { voice, at, refade } if voice == ID => Some((at, refade)),
            _ => None,
        })
        .collect()
}

/// A voice whose end was moved into its fade-out (4 500 of 5 000 frames in, to 4 700), taken
/// over 4 550 in by a voice playing the rest (its frames left the same) with a 40-frame
/// crossfade: the old voice reports its restart, every EndAt it takes is answered, and the new
/// voice started with that restart plays it on, so the two add up to the old voice alone on
/// every frame. A restart that could not be a gain or a length plays the plain fade-out.
#[test]
fn a_voice_taking_over_goes_on_with_the_restarted_fade_out_it_is_given() {
    let table = || vec![once(0, 0, 5_000)];
    let fade = Fade::new(1_000, Curve::Linear);
    let (mut ctl, mut r) = setup(config(1));
    start_sliced(&mut ctl, 0, &[0.5; 5_000], table(), fade);
    end_at(&mut ctl, 4_500, 0, 4_700);
    // An end that changes nothing is answered too.
    end_at(&mut ctl, 4_520, 0, 4_700);
    let want = render(&mut r, 6_000);
    let got = refades(&events(&mut ctl));
    let (Some(refade), Some(again)) = (got[0].1, got[1].1) else {
        panic!("{got:?}")
    };
    assert_eq!((got.len(), got[0].0, got[1].0), (2, 4_500, 4_520));
    assert_eq!(refade.len, 200);
    assert!((refade.from - 0.5).abs() < 1e-6, "{refade:?}");
    assert_eq!(again, refade, "unchanged by an end that does not move");

    let moved = |carried: Option<Refade>| {
        let (mut ctl, mut r) = setup(config(1));
        start_sliced(&mut ctl, 0, &[0.5; 5_000], table(), fade);
        end_at(&mut ctl, 4_500, 0, 4_700);
        let swap = 4_550;
        let crossfade = Fade::new(40, Curve::Linear);
        ctl.send(
            swap,
            CommandKind::StopVoice {
                voice: ID,
                fade: crossfade,
            },
        );
        let mut v = voice(&ctl, 2, source(&[0.5; 150]), 1);
        v.slices = vec![once(0, 4_550, 150)];
        v.fade_out = fade;
        v.crossfade = crossfade;
        v.refade = carried;
        send_start(&mut ctl, swap, v);
        render(&mut r, 6_000)
    };
    let out = moved(Some(refade));
    for (p, (&a, &w)) in out.iter().zip(&want).enumerate() {
        assert!((a - w).abs() <= 1.1e-6, "frame {p}: {a}, want {w}");
    }
    // Plain fade-out for a restart of no length or no gain: a quarter of the way down the
    // 1 000-frame fade with 100 frames left, not the restart's half.
    for bad in [
        Refade { from: 0.5, len: 0 },
        Refade {
            from: f32::NAN,
            len: 200,
        },
    ] {
        let out = moved(Some(bad));
        let plain = 0.5 * 100.0 / 1_000.0;
        assert!((out[4_599] - plain).abs() < 1e-3, "{bad:?}: {}", out[4_599]);
    }
}

/// A devamp jump reports the voice's fade-out restart on the jump's sample: one leaving less
/// than the fade-out restarts it over what is left; one leaving more has none.
#[test]
fn a_devamp_jump_reports_the_restarted_fade_out() {
    for (fade, restarted) in [(1_000u64, true), (100, false)] {
        let (mut ctl, mut r) = setup(config(1));
        let slices = plan(0..600, &[100], &[Plays::Times(2), Plays::Times(1)], 0).unwrap();
        let ring = unrolled(&slices);
        start_sliced(&mut ctl, 0, &ring, slices, Fade::new(fade, Curve::Linear));
        // In the last play of the loop: no stream needed, the ring goes on with the rest.
        ctl.send(
            150,
            CommandKind::Devamp {
                voice: ID,
                stop: false,
            },
        );
        let _ = render(&mut r, 1_000);
        let got = refades(&events(&mut ctl));
        assert_eq!(got.len(), 1, "fade {fade}: {got:?}");
        assert_eq!(got[0].0, 200, "fade {fade}");
        assert_eq!(
            got[0].1.map(|f| f.len),
            restarted.then_some(500),
            "fade {fade}"
        );
    }
}

fn once(index: u32, start: u64, frames: u64) -> Slice {
    Slice {
        index,
        start,
        frames,
        plays: Plays::Times(1),
    }
}

/// A slice table edited while it plays: the engine replaces the voice in step with one playing
/// the new table from where the sound is, stopping the old with a crossfade on the sample the
/// new one starts on with the same fade-in. Both play the same frames over the crossfade, so
/// what is heard is the old table up to the swap, then the new one, every sample within float
/// rounding of its frame, with nothing allocated on the audio thread. A swap onto a seam of the
/// new table (a pass ending just where the sound is) cuts from one voice to the other with no
/// fade, sample-exact.
#[test]
fn a_voice_replaced_in_step_by_one_with_a_new_table_is_heard_with_no_seam() {
    for seam in [false, true] {
        let (mut ctl, mut r) = setup(config(1));
        let old = vec![once(0, 0, 600)];
        start_sliced(&mut ctl, 7, &unrolled(&old), old, Fade::NONE);
        // The old voice is at file frame 200 on the swap: a marker at 300 loops 0..300 twice
        // more, or (`seam`) a marker at 200, just where the sound is, ends a pass there.
        let swap = 7 + 200;
        let (new, crossfade) = if seam {
            (vec![once(0, 0, 200), once(1, 200, 400)], Fade::NONE)
        } else {
            let again = Slice {
                plays: Plays::Times(2),
                ..once(0, 0, 300)
            };
            (
                vec![once(0, 200, 100), again, once(1, 300, 300)],
                Fade::new(40, Curve::Linear),
            )
        };
        ctl.send(
            swap,
            CommandKind::StopVoice {
                voice: ID,
                fade: crossfade,
            },
        );
        let mut v = voice(&ctl, 2, source(&unrolled(&new)), 1);
        v.slices = new.clone();
        v.fade_in = crossfade;
        send_start(&mut ctl, swap, v);
        let out = render(&mut r, 2_000);
        let mut want: Vec<f32> = (0..200).map(marker).collect();
        want.extend(unrolled(&new));
        let heard = &out[7..7 + want.len()];
        for (p, (&got, &w)) in heard.iter().zip(&want).enumerate() {
            if seam {
                assert_eq!(got, w, "seam: sample {p}");
            } else {
                assert!((got - w).abs() <= 1e-6 * w, "sample {p}: {got}, want {w}");
            }
        }
        assert!(out[7 + want.len()..].iter().all(|&s| s == 0.0));
        let ev = events(&mut ctl);
        assert!(
            ev.contains(&Event::VoiceFinished {
                voice: ID,
                at: swap + crossfade.frames,
                reason: FinishReason::Stopped,
            }),
            "seam {seam}: {ev:?}"
        );
    }
}
