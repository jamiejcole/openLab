// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Auditions (PB-09): cues tried on outputs of their own while the show runs, rendered offline on
//! a device whose first two outputs are the house (patch A) and the next two the operator's
//! headphones (patch B), or on a device each.

use std::time::Duration;

use crate::devices::{DEV2, DEV2_NAME, audio_b, patch_b, two_device_show};
use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, ErrorCode, LogLevel, Outcome, Request, RuntimeChange, ServerMessage,
    TransportAction, WireCueState, WireWarning,
};
use openlab_core::{
    AuditionOutput, AuditionOutputs, AuditionRow, AuditionVideo, Command, ContinueMode, Cue,
    CueKind, CueProperty, CueState, DeviceInfo, FadeCueCurve, FadeCurve, FadeLevels, PatchId,
    PatchMapping, SliceMarker, WorkspaceSetting,
};
use openlab_engine::control::offline::OfflineShow;

const HOUSE: [usize; 2] = [0, 1];
const PHONES: [usize; 2] = [2, 3];

fn to_phones() -> AuditionOutputs {
    let on = AuditionOutput::Patch(patch_b());
    AuditionOutputs {
        audio: on,
        timecode: on,
        ..AuditionOutputs::default()
    }
}

fn nowhere() -> AuditionOutputs {
    AuditionOutputs {
        audio: AuditionOutput::None,
        timecode: AuditionOutput::None,
        ..AuditionOutputs::default()
    }
}

fn mapping(channels: impl IntoIterator<Item = u32>) -> Option<PatchMapping> {
    Some(PatchMapping {
        device: "Offline".into(),
        channels: channels.into_iter().collect(),
        system: false,
    })
}

/// `cues` with the house and the headphones on one device of four outputs, auditions on
/// `outputs`; `most`: the voices its mixer and the streams its disk side have room for.
fn rig_with(cues: Vec<Cue>, outputs: AuditionOutputs, most: (usize, usize)) -> OfflineShow {
    rig_of(cues, outputs, most, 2)
}

/// [`rig_with`], the house the first `wide` outputs of the device and the headphones as many
/// after them.
fn rig_of(
    cues: Vec<Cue>,
    outputs: AuditionOutputs,
    most: (usize, usize),
    wide: u32,
) -> OfflineShow {
    let mut ws = workspace(cues);
    let house = &mut ws.patches[0].outputs;
    let one = house[0].clone();
    house.resize(wide as usize, one);
    let mut patch = ws.patches[0].clone();
    patch.id = patch_b();
    patch.name = "Phones".into();
    ws.patches.push(patch);
    ws.settings.audition = outputs;
    let mut c = config(&ws);
    c.devices = vec![DeviceInfo {
        name: "Offline".into(),
        output_channels: 2 * wide,
    }];
    for (patch, on) in [(patch_id(), 0..wide), (patch_b(), wide..2 * wide)] {
        let on = mapping(on).unwrap();
        c.machine.set_patch_mapping(ws.id, patch, on).unwrap();
    }
    c.mixer_patches = 4;
    c.streamer.max_streams = most.1;
    if most.1 < 8 {
        // No primes: they would hold streams of their own.
        c.max_primes = 0;
    }
    let mut m = mixer_config();
    (m.output_channels, m.patches, m.max_voices) = (2 * wide as usize, 4, most.0);
    let mut s = OfflineShow::new(ws, m, c).unwrap();
    s.settle_media();
    s
}

fn rig(cues: Vec<Cue>) -> OfflineShow {
    rig_with(cues, to_phones(), (64, 256))
}

fn heard(s: &OfflineShow, channels: [usize; 2]) -> bool {
    channels
        .iter()
        .any(|&c| first_nonzero(&s.channel(c)).is_some())
}

fn same(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn audition(s: &mut OfflineShow, n: u128) -> Vec<ServerMessage> {
    s.transport(TransportAction::Start {
        cue: id(n),
        audition: true,
    })
}

fn preview(s: &mut OfflineShow, n: u128) {
    s.transport(TransportAction::Preview {
        cue: id(n),
        audition: true,
    });
}

fn notices(msgs: &[ServerMessage]) -> Vec<String> {
    (warnings(msgs).into_iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, .. } => Some(code),
            _ => None,
        })
        .collect()
}

fn request(s: &mut OfflineShow, request: Request) -> Outcome {
    let sent = s.request_id();
    result(&s.send(ClientMessage::Request { id: sent, request }))
}

fn result(replies: &[ServerMessage]) -> Outcome {
    (replies.iter())
        .find_map(|m| match m {
            ServerMessage::Result { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .expect("no result")
}

fn map(s: &mut OfflineShow, patch: PatchId, mapping: Option<PatchMapping>) {
    let done = request(s, Request::SetPatchMapping { patch, mapping });
    assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
}

fn command(s: &mut OfflineShow, command: Command) {
    let sent = s.request_id();
    let replies = s.send(ClientMessage::Command {
        id: sent,
        command: Box::new(command),
        coalesce: None,
    });
    let done = result(&replies);
    assert!(matches!(done, Outcome::Ok(_)), "{done:?}");
}

/// Changes cue `n`'s kind by `f`, as an inspector edit does.
fn edit(s: &mut OfflineShow, n: u128, f: impl FnOnce(&mut CueKind)) {
    let mut value = (s.control().workspace().find_cue(id(n)).unwrap())
        .kind
        .clone();
    f(&mut value);
    let property = CueProperty::Kind { value };
    command(
        s,
        Command::SetCueProperty {
            id: id(n),
            property,
        },
    );
}

fn set_master(kind: &mut CueKind, db: f64) {
    if let CueKind::Audio { levels, .. } = kind {
        levels.master_db = db;
    }
}

fn then(mut c: Cue, mode: ContinueMode) -> Cue {
    c.continue_mode = mode;
    c
}

fn fade(n: u128, target: u128, frames: u64, db: f64) -> Cue {
    let levels = FadeLevels {
        gangs: Box::default(),
        input_db: Box::default(),
        master_db: Some(db),
        output_db: vec![],
        crosspoints: vec![],
    };
    cue(
        n,
        CueKind::Fade {
            target: Some(id(target)),
            duration: secs(frames),
            curve: FadeCueCurve::like(FadeCurve::Linear),
            levels,
            stop_target_when_done: false,
            mode: Default::default(),
            geometry: Default::default(),
            path: Default::default(),
            patch_levels: Default::default(),
            rate: Default::default(),
            target_patch: None,
            target_type: Default::default(),
            effects: Default::default(),
        },
    )
}

/// A file of `frames` whose every frame is another value, so a sample out of place shows.
fn tone(frames: usize) -> std::path::PathBuf {
    let x: Vec<f32> = (0..frames)
        .map(|i| (i as f32 * 0.37).sin() * 0.5 + 0.001)
        .collect();
    wav(&x)
}

/// Three cues joined by auto-continue and auto-follow, auditioned with GO: the headphones hear
/// sample for sample what the house hears of a GO, the house nothing; the rows are marked in turn
/// and the playhead passes the sequence. No start used, or cost the show, a primed stream.
#[test]
fn an_audition_go_is_heard_on_the_audition_patch_alone_with_the_shows_timing() {
    let a = tone(3000);
    let cues = || {
        let mut second = then(audio(2, &a, 1), ContinueMode::AutoFollow);
        second.pre_wait = secs(500);
        let first = then(audio(1, &a, 0), ContinueMode::AutoContinue);
        vec![first, second, audio(3, &a, 0), audio(4, &a, 0)]
    };
    let run = |audition: bool| {
        let mut s = rig(cues());
        s.run(BLOCK);
        let list = list_id();
        s.transport(TransportAction::Go { list, audition });
        s.run(9000);
        s
    };
    let (mut tried, shown) = (run(true), run(false));
    assert!(heard(&shown, HOUSE) && !heard(&shown, PHONES));
    assert!(!heard(&tried, HOUSE), "heard in the house");
    for (phones, house) in PHONES.into_iter().zip(HOUSE) {
        assert!(same(&tried.channel(phones), &shown.channel(house)));
    }
    let marks: Vec<_> = (changes(&tried.take_outbound()).into_iter())
        .filter_map(|c| match c {
            RuntimeChange::Auditioning { cue, active } => Some((cue, active)),
            _ => None,
        })
        .collect();
    let marked = |n| marks.iter().filter(|(c, _)| *c == id(n)).count();
    assert_eq!([marked(1), marked(2), marked(3)], [2, 2, 2], "{marks:?}");
    let engine = tried.control().engine();
    assert_eq!(engine.playhead(list_id()), Some(id(4)));
    assert!(engine.played().next().is_none());
    assert_eq!(tried.control().prime_hits(), 0);
    assert!(tried.control().is_idle());
}

/// House outputs in the random shows: each cue has one of its own. Three voices or more on one
/// output are added up in the order the mixer's pool has them, which an audition's place in it can
/// change, and with it the sum's last bit; two are the same either way round.
const ALONE: u32 = 8;

/// Audio cue `n` on output `n - 1` of the patch it plays through.
fn alone(n: u128, path: &std::path::Path) -> Cue {
    let mut c = audio(n, path, n as u32 - 1);
    if let CueKind::Audio { levels, .. } = &mut c.kind {
        let one = levels.outputs[0];
        levels.outputs.resize(ALONE as usize, one);
    }
    c
}

/// One step of a random show, and of the auditions beside it.
#[derive(Clone, Copy, Debug)]
enum Act {
    Show(u64, u128),
    Audition(u64, u128),
}

fn act(s: &mut OfflineShow, act: Act) {
    let edited = [1, 2, 3];
    match act {
        Act::Show(kind, n) => {
            let cue = id(n);
            let at = secs(700);
            // The operator's click in the timeline of a cue that only auditions is the audition's.
            let kind = match s.control().engine().state(cue).is_active() {
                false if kind == 4 => 3,
                _ => kind,
            };
            let action = match kind {
                0..=2 => TransportAction::Start {
                    cue,
                    audition: false,
                },
                3 => TransportAction::Load { cue, at },
                4 => TransportAction::Seek { cue, position: at },
                5 => TransportAction::Stop {
                    cue,
                    fade_out: None,
                },
                6 => TransportAction::PauseAll,
                7 => TransportAction::ResumeAll,
                8 => TransportAction::Panic,
                9 => TransportAction::StopAll,
                10 => TransportAction::Go {
                    list: list_id(),
                    audition: false,
                },
                // A cue has one preview at a time: the show's are of cues the auditions' are not.
                11 => TransportAction::Preview {
                    cue: id(6 + n % 2),
                    audition: false,
                },
                12 => {
                    let n = edited[n as usize % 3];
                    return edit(s, n, |k| set_master(k, -(n as f64) * 3.0));
                }
                13 => {
                    let n = edited[n as usize % 3];
                    return edit(s, n, |k| {
                        if let CueKind::Audio { end_time, .. } = k {
                            *end_time = Some(secs(3600));
                        }
                    });
                }
                14 => return map(s, patch_id(), mapping((0..ALONE).rev())),
                15 => return map(s, patch_id(), mapping(0..ALONE)),
                _ => TransportAction::ResetAll,
            };
            s.transport(action);
        }
        Act::Audition(kind, n) => match kind {
            0..=3 => drop(audition(s, n)),
            4 | 5 => preview(s, 1 + n % 3),
            // The switch is the app's to send by: it moves nothing that runs, nor what others start.
            8 | 9 => drop(request(s, Request::SetAlwaysAudition { on: kind == 8 })),
            6 => map(s, patch_b(), mapping((ALONE..2 * ALONE).rev())),
            _ => map(s, patch_b(), mapping(ALONE..2 * ALONE)),
        },
    }
}

/// The thing an audition must never do: whatever is played, faded, stopped, panicked, loaded,
/// sought, edited, previewed and mapped again in the show, the house hears the same samples with
/// auditions of the same cues, of Fades and Stops aimed at them and of cues that duck, stop and
/// start others beside it, as without.
#[test]
fn the_house_is_sample_for_sample_the_same_whatever_auditions() {
    let files = [tone(4000), tone(5000), tone(2500)];
    let cues = || {
        let looping = with_slices(alone(3, &files[2]), &[(secs(1000), 0)], 1);
        let mut ducks = alone(6, &files[1]);
        ducks.duck_others.enabled = true;
        ducks.duck_others.db = -9.0;
        let mut stops = alone(7, &files[0]);
        // Played from memory.
        if let CueKind::Audio { preload, .. } = &mut stops.kind {
            *preload = true;
        }
        stops.fade_and_stop_others.enabled = true;
        stops.fade_and_stop_others.duration = secs(300);
        vec![
            then(alone(1, &files[0]), ContinueMode::AutoContinue),
            alone(2, &files[1]),
            looping,
            fade(4, 1, 1200, -20.0),
            fade(5, 3, 900, -12.0),
            ducks,
            stops,
            cue(
                8,
                CueKind::Stop {
                    target: Some(id(2)),
                },
            ),
        ]
    };
    let mut tried = 0;
    for seed in 1..=24u64 {
        let mut rng = seed;
        let mut next = |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) % n
        };
        let script: Vec<Vec<Act>> = (0..40)
            .map(|_| {
                (0..next(3))
                    .map(|_| match next(2) {
                        0 => Act::Show(next(17), u128::from(next(8)) + 1),
                        _ => Act::Audition(next(10), u128::from(next(8)) + 1),
                    })
                    .collect()
            })
            .collect();
        let render = |auditions: bool| {
            let mut s = rig_of(cues(), to_phones(), (64, 256), ALONE);
            for acts in &script {
                for &a in acts {
                    if auditions || matches!(a, Act::Show(..)) {
                        act(&mut s, a);
                    }
                }
                s.run(BLOCK * 5);
            }
            assert_eq!(s.stalls(), 0);
            s
        };
        let (without, beside) = (render(false), render(true));
        for c in 0..ALONE as usize {
            let (a, b) = (without.channel(c), beside.channel(c));
            let at = a
                .iter()
                .zip(&b)
                .position(|(x, y)| x.to_bits() != y.to_bits());
            assert_eq!(at, None, "seed {seed}, output {c}: {script:?}");
        }
        let phones = |s: &OfflineShow| {
            (ALONE..2 * ALONE).any(|c| first_nonzero(&s.channel(c as usize)).is_some())
        };
        assert!(!phones(&without));
        tried += usize::from(phones(&beside));
    }
    assert!(tried > 12, "auditions were heard in {tried} runs of 24");
}

/// Nothing chosen: an audition plays through the cue's own patch, as a start does.
#[test]
fn an_audition_with_nothing_set_plays_on_the_shows_outputs() {
    let a = tone(2000);
    let run = |audition| {
        let mut s = rig_with(vec![audio(1, &a, 0)], AuditionOutputs::default(), (64, 256));
        let cue = id(1);
        s.transport(TransportAction::Start { cue, audition });
        s.run(3000);
        s
    };
    let (tried, shown) = (run(true), run(false));
    assert!(heard(&tried, HOUSE));
    assert!(same(tried.audio(), shown.audio()));
}

/// No output chosen: nothing is heard anywhere, and the sequence keeps its time. The mixer slot it
/// plays through goes back afterwards.
#[test]
fn an_audition_sent_nowhere_is_silent_and_keeps_its_time() {
    let a = tone(2000);
    let first = then(audio(1, &a, 0), ContinueMode::AutoFollow);
    let mut s = rig_with(vec![first, audio(2, &a, 1)], nowhere(), (64, 256));
    let free = s.control().free_mixer_patches();
    let from = s.now();
    audition(&mut s, 1);
    s.run(1000);
    let engine = s.control().engine();
    assert_eq!(engine.audition_state(id(1)), CueState::Running);
    assert_eq!(s.control().live_voices(), 1);
    assert_eq!(s.control().free_mixer_patches(), free - 1);
    s.run_until(from + 2000 + BLOCK * 2);
    let engine = s.control().engine();
    assert_eq!(engine.audition_state(id(1)), CueState::Idle);
    assert_eq!(engine.audition_state(id(2)), CueState::Running);
    s.run(3000);
    assert!(s.audio().iter().all(|x| *x == 0.0));
    assert!(s.control().is_idle());
    assert_eq!(s.control().free_mixer_patches(), free);
    assert_eq!(notices(&s.take_outbound()), Vec::<String>::new());
}

/// An audition patch with no device: its cue is skipped with a notice and what follows goes on,
/// all of it silent in the house. Cleared mid-audition: it ends, the show plays on.
#[test]
fn an_audition_whose_patch_plays_nowhere_never_falls_back_to_the_house() {
    let a = tone(6000);
    let mut s = rig(vec![audio(1, &a, 0), audio(2, &a, 0)]);
    start(&mut s, 1);
    audition(&mut s, 2);
    s.run(1000);
    s.take_outbound();
    map(&mut s, patch_b(), None);
    s.run(1000);
    assert_eq!(notices(&s.take_outbound()), vec!["audition_failed"]);
    let engine = s.control().engine();
    assert_eq!(engine.audition_state(id(2)), CueState::Idle);
    assert_eq!(engine.state(id(1)), CueState::Running);
    let ended = last_nonzero(&s.channel(2)).unwrap();
    audition(&mut s, 2);
    s.run(1000);
    let msgs = s.take_outbound();
    assert_eq!(notices(&msgs), vec!["audition_output_unusable"]);
    assert_eq!(last_nonzero(&s.channel(2)), Some(ended));
    s.run(4000);
    let mut alone = rig(vec![audio(1, &a, 0), audio(2, &a, 0)]);
    start(&mut alone, 1);
    alone.run(8000);
    assert!(same(&s.channel(0), &alone.channel(0)[..s.channel(0).len()]));
}

/// Its cue's own patch mapped elsewhere and cleared, a seek, its slices, levels and end edited:
/// an audition stays on the headphones through each. One whose own patch has no device plays there
/// all the same, and its row is broken as before afterwards.
#[test]
fn an_audition_stays_on_its_patch_whatever_is_done_to_its_cue() {
    let a = tone(9000);
    let mut s = rig(vec![audio(1, &a, 0)]);
    map(&mut s, patch_id(), None);
    s.run(BLOCK);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    audition(&mut s, 1);
    let heard_on = |s: &mut OfflineShow| {
        let from = s.channel(2).len();
        s.run(800);
        let phones = s.channel(2);
        assert!(
            phones[from + 400..].iter().any(|x| *x != 0.0),
            "went silent"
        );
        assert!(!heard(s, HOUSE), "heard in the house");
    };
    heard_on(&mut s);
    map(&mut s, patch_id(), mapping([0, 1]));
    heard_on(&mut s);
    map(&mut s, patch_id(), mapping([1, 0]));
    heard_on(&mut s);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position: secs(4000),
    });
    heard_on(&mut s);
    edit(&mut s, 1, |k| set_master(k, -6.0));
    edit(&mut s, 1, |k| {
        if let CueKind::Audio { slices, .. } = k {
            *slices = vec![SliceMarker {
                time: secs(6000),
                play_count: 3.into(),
            }];
        }
    });
    heard_on(&mut s);
    s.transport(TransportAction::Pause { cue: id(1) });
    s.run(400);
    s.transport(TransportAction::Resume { cue: id(1) });
    heard_on(&mut s);
    map(&mut s, patch_id(), None);
    heard_on(&mut s);
    s.transport(TransportAction::StopAll);
    s.run(800);
    assert_eq!(s.control().engine().state(id(1)), CueState::Broken);
    assert!(s.control().is_idle());
}

/// GO on a cue that auditions, or is paused in it: the headphones fade out within 50 ms and the
/// house hears it from its start. The reverse is refused with a notice, and changes nothing.
#[test]
fn a_cue_started_in_the_show_leaves_its_audition_and_not_the_other_way_round() {
    let a = tone(6000);
    for paused in [false, true] {
        let mut s = rig(vec![audio(1, &a, 0)]);
        let mut alone = rig(vec![audio(1, &a, 0)]);
        audition(&mut s, 1);
        for s in [&mut s, &mut alone] {
            s.run(1600);
            if paused {
                s.transport(TransportAction::PauseAll);
            }
            s.run(800);
        }
        s.take_outbound();
        let at = start(&mut s, 1) as usize;
        start(&mut alone, 1);
        s.run(1600);
        alone.run(1600);
        // The other way round: the cue is playing in the show.
        assert!(notices(&s.take_outbound()).is_empty());
        audition(&mut s, 1);
        s.run(1600);
        alone.run(1600);
        assert_eq!(notices(&s.take_outbound()), vec!["audition_in_show"]);
        for c in HOUSE {
            assert!(same(&s.channel(c), &alone.channel(c)));
        }
        let gone = last_nonzero(&s.channel(2)).unwrap();
        let limit = at + RATE as usize / 20 + BLOCK as usize;
        assert!(gone <= limit, "{gone} after {at}");
    }
}

/// Panic fades auditions with the show and its second press cuts both; Stop All, and closing the
/// workspace, silence them too.
#[test]
fn panic_stop_all_and_closing_silence_auditions() {
    let a = tone(20_000);
    for how in 0..4 {
        let mut s = rig(vec![audio(1, &a, 0), audio(2, &a, 0), audio(3, &a, 0)]);
        start(&mut s, 1);
        audition(&mut s, 2);
        preview(&mut s, 3);
        s.run(1600);
        let at = s.now() as usize;
        // The panic lasts 0.1 s here.
        let within = match how {
            0 => {
                s.transport(TransportAction::Panic);
                RATE as usize / 10
            }
            1 => {
                s.transport(TransportAction::Panic);
                s.transport(TransportAction::Panic);
                0
            }
            2 => {
                s.transport(TransportAction::HardStopAll);
                0
            }
            _ => {
                let doc = s.control().doc_ids()[0];
                s.close_doc(doc, true).unwrap();
                0
            }
        };
        s.run(3200);
        let ends = [0, 2].map(|c| last_nonzero(&s.channel(c)).unwrap() + 1);
        assert!(ends[0] <= at + within, "{how}: the house to {ends:?}, {at}");
        assert!(
            ends[1] <= at + within,
            "{how}: the phones to {ends:?}, {at}"
        );
        assert!(ends[1] + 8 >= at + within, "{how}: cut early, {ends:?}");
        assert!(s.control().is_idle(), "{how}");
    }
}

/// The mixer's voices, or the disk's streams, all taken: a start in the show ends the oldest
/// audition and plays from its first sample, as it would alone; one more audition is what fails.
#[test]
fn a_start_of_the_show_takes_the_place_of_the_oldest_audition() {
    let a = tone(8000);
    for most in [(3, 256), (64, 3)] {
        let cues = || (1..=5).map(|n| audio(n, &a, 0)).collect::<Vec<_>>();
        let mut s = rig_with(cues(), to_phones(), most);
        let mut alone = rig_with(cues(), to_phones(), most);
        for n in [1, 2, 3] {
            audition(&mut s, n);
            s.run(BLOCK);
            alone.run(BLOCK);
        }
        s.take_outbound();
        for s in [&mut s, &mut alone] {
            start(s, 4);
            s.run(800);
        }
        assert_eq!(
            notices(&s.take_outbound()),
            vec!["audition_failed"],
            "{most:?}"
        );
        let engine = s.control().engine();
        let tried: Vec<_> = engine.auditioning().collect();
        assert_eq!(tried, vec![id(2), id(3)], "{most:?}");
        assert_eq!(engine.state(id(4)), CueState::Running);
        for c in HOUSE {
            assert!(same(&s.channel(c), &alone.channel(c)), "{most:?}");
        }
    }
}

/// A cue with a picture has no audition output yet: auditioned itself it is refused by name and
/// nothing starts; inside a sequence it is skipped with a notice and the rest is heard in time.
#[test]
fn a_cue_with_a_picture_is_not_auditioned_and_says_so() {
    let a = tone(2000);
    let text = CueKind::Text {
        stage: None,
        geometry: Default::default(),
        style: Default::default(),
    };
    let cues = vec![
        then(audio(1, &a, 0), ContinueMode::AutoContinue),
        then(cue(2, text), ContinueMode::AutoContinue),
        audio(3, &a, 1),
    ];
    let outputs = AuditionOutputs {
        video: AuditionVideo::None,
        ..to_phones()
    };
    let mut s = rig_with(cues, outputs, (64, 256));
    let (cue, audition) = (id(2), true);
    let start = |cue| TransportAction::Start { cue, audition };
    let actions = vec![start(id(1)), start(cue)];
    for action in [
        start(cue),
        TransportAction::Preview { cue, audition },
        TransportAction::Batch { actions },
    ] {
        let Outcome::Error(e) = result(&s.transport(action.clone())) else {
            panic!("{action:?}");
        };
        assert_eq!(e.code, ErrorCode::Unsupported);
    }
    s.run(400);
    assert_eq!(s.control().engine().auditioning().count(), 0);
    assert_eq!(s.control().live_voices(), 0);
    let list = list_id();
    let from = s.channel(2).len();
    s.transport(TransportAction::Go { list, audition });
    s.run(3000);
    assert_eq!(notices(&s.take_outbound()), vec!["audition_failed"]);
    assert!(!heard(&s, HOUSE));
    for c in PHONES {
        assert_eq!(
            first_nonzero(&s.channel(c)[from..]),
            Some(BLOCK as usize),
            "{c}"
        );
    }
    assert!(s.control().is_idle());
}

/// The two devices of `two_device_show`, the show on the first and auditions on the second, which
/// is unplugged: the auditions end, start nothing and are not left paused, and the show does not
/// miss a sample. Back again, the cue can be auditioned at once.
#[test]
fn an_audition_ends_with_its_device_and_the_show_plays_on() {
    let a = tone(60_000);
    let run = |auditions: bool| {
        let first = then(audio(2, &a, 0), ContinueMode::AutoFollow);
        let cues = vec![audio(1, &a, 0), first, audio(3, &a, 0), audio_b(4, &a, 1)];
        let mut s = two_device_show(cues);
        let row = AuditionRow::Audio {
            value: AuditionOutput::Patch(patch_b()),
        };
        let sent = s.request_id();
        s.send(ClientMessage::Command {
            id: sent,
            command: Box::new(Command::SetWorkspaceSetting {
                setting: WorkspaceSetting::Audition { row },
            }),
            coalesce: None,
        });
        let start = |cue, audition| TransportAction::Start { cue, audition };
        s.transport(start(id(1), false));
        s.transport(start(id(4), false));
        if auditions {
            s.transport(start(id(2), true));
        }
        s.run(1600);
        s.take_outbound();
        s.fake.unplug(DEV2, true);
        s.settle_devices();
        s.run(1600);
        let told = notices(&s.take_outbound());
        s.fake.plug(crate::show::device::listed(DEV2, DEV2_NAME, 2));
        s.wait_wall(Duration::from_secs(1), 2);
        let from = s.device_channel(DEV2, 0).len();
        s.run(1600);
        (s, told, from)
    };
    let (alone, ..) = run(false);
    let (mut s, told, from) = run(true);
    assert!(told.iter().any(|c| c == "audition_failed"), "{told:?}");
    let engine = s.control().engine();
    assert_eq!(engine.auditioning().count(), 0);
    assert_eq!(engine.audition_state(id(2)), CueState::Idle);
    assert_eq!(engine.state(id(1)), CueState::Running);
    assert_eq!(engine.state(id(4)), alone.control().engine().state(id(4)));
    let n = s.channel(0).len().min(alone.channel(0).len());
    assert!(n > 3000 && same(&s.channel(0)[..n], &alone.channel(0)[..n]));
    let back = s.device_channel(DEV2, 0);
    assert!(back[from..].iter().all(|x| *x == 0.0), "it went on");
    s.transport(TransportAction::Start {
        cue: id(2),
        audition: true,
    });
    s.run(800);
    let again = s.device_channel(DEV2, 0);
    assert!(again[back.len()..].iter().any(|x| *x != 0.0));
}

/// What clients see of an auditioning cue: its state, its time running on and its level, as of a
/// playing one, and none of it once it is over.
#[test]
fn clients_see_an_audition_play() {
    let a = wav(&dc(4000, 0.5));
    let mut s = rig(vec![audio(1, &a, 0)]);
    audition(&mut s, 1);
    s.run(3200);
    let msgs = s.take_outbound();
    let played = states(&msgs, id(1));
    assert!(played.iter().any(|(s, _)| *s == WireCueState::Running));
    let mut elapsed = 0.0f64;
    let mut level = 0.0f32;
    for m in &msgs {
        match m {
            ServerMessage::Progress { items, .. } => {
                for i in items.iter().filter(|i| i.cue == id(1)) {
                    assert!(i.elapsed >= elapsed);
                    elapsed = i.elapsed;
                }
            }
            ServerMessage::Meters { cues, .. } => {
                for c in cues.iter().filter(|c| c.cue == id(1)) {
                    level = level.max(c.peaks[0]);
                }
            }
            ServerMessage::Log { level, message } => {
                assert!(*level != LogLevel::Error, "{message}");
            }
            _ => {}
        }
    }
    assert!(elapsed > secs(2400), "{elapsed}");
    assert!((level - 0.5).abs() < 1e-3, "{level}");
    s.run(3200);
    s.take_outbound();
    s.run(3200);
    let after = s.take_outbound();
    let shows = |m: &ServerMessage| {
        matches!(m, ServerMessage::Progress { items, .. } if !items.is_empty())
            || matches!(m, ServerMessage::Meters { cues, .. } if !cues.is_empty())
    };
    assert!(!after.iter().any(shows), "{after:?}");
}

/// A Timecode cue goes by its own row: its code sounds on that patch and stays out of the house;
/// with the row on nothing it runs in silence.
#[test]
fn a_timecode_cue_auditions_on_the_patch_of_its_own_row() {
    let ltc = || {
        let kind = CueKind::Timecode {
            patch: patch_id(),
            channel: 1,
            rate: openlab_core::TimecodeRate::Fps25,
            start_frame: 0,
            end_frame: None,
        };
        vec![cue(1, kind)]
    };
    for (timecode, sounds) in [(to_phones().timecode, true), (AuditionOutput::None, false)] {
        let outputs = AuditionOutputs {
            timecode,
            ..AuditionOutputs::default()
        };
        let mut s = rig_with(ltc(), outputs, (64, 256));
        audition(&mut s, 1);
        s.run(1600);
        assert_eq!(heard(&s, PHONES), sounds);
        assert!(!heard(&s, HOUSE));
        let engine = s.control().engine();
        assert_eq!(engine.audition_state(id(1)), CueState::Running);
        s.transport(TransportAction::Stop {
            cue: id(1),
            fade_out: None,
        });
        s.run(800);
        assert!(s.control().is_idle());
    }
}
