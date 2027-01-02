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
    ClientMessage, LogLevel, Outcome, Request, RuntimeChange, ServerMessage, TransportAction,
    WireCueState, WireWarning,
};
use openlab_core::{
    AuditionOutput, AuditionOutputs, AuditionRow, Command, ContinueMode, Cue, CueId, CueKind,
    CueProperty, CueState, DeviceInfo, FadeCueCurve, FadeCurve, FadeLevels, PatchId, PatchMapping,
    ScrubOf, SliceMarker, WorkspaceSetting,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{DocId, DocSource};
use serde_json::json;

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
    let mut ws = workspace(cues);
    let mut patch = ws.patches[0].clone();
    patch.id = patch_b();
    patch.name = "Phones".into();
    ws.patches.push(patch);
    ws.settings.audition = outputs;
    let mut c = config(&ws);
    c.devices = vec![DeviceInfo {
        name: "Offline".into(),
        output_channels: 4,
    }];
    for (patch, on) in [(patch_id(), [0, 1]), (patch_b(), [2, 3])] {
        let on = mapping(on).unwrap();
        c.machine.set_patch_mapping(ws.id, patch, on).unwrap();
    }
    c.mixer_patches = 4;
    c.streamer.max_streams = most.1;
    c.streamer.after_prepare = at_once;
    if most.1 < 8 {
        // No primes: they would hold streams of their own.
        c.max_primes = 0;
    }
    let mut m = mixer_config();
    (m.output_channels, m.patches, m.max_voices) = (4, 4, most.0);
    let mut s = OfflineShow::new(ws, m, c).unwrap();
    s.settle_media();
    s
}

/// Every stream is filled as soon as it is made: whether a seek finds its stream ready at once or a
/// block later is otherwise the disk workers' speed, and a render that of the machine's load.
fn at_once(stream: &openlab_audio::StreamHandle) {
    let _ = stream.wait_primed(Duration::from_secs(30));
}

fn rig(cues: Vec<Cue>) -> OfflineShow {
    rig_with(cues, to_phones(), (64, 256))
}

fn effect_id(n: u128) -> serde_json::Value {
    json!(uuid::Uuid::from_u128(n))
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
            picture_effects: Default::default(),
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
                4 if n % 2 == 0 => TransportAction::Scrub {
                    cue,
                    to: at,
                    of: ScrubOf::Action,
                },
                4 => TransportAction::Seek { cue, position: at },
                5 => TransportAction::Stop {
                    cue,
                    fade_out: None,
                },
                6 => TransportAction::PauseAll,
                7 => TransportAction::ResumeAll,
                8 => TransportAction::PANIC,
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
                14 => return map(s, patch_id(), mapping([1, 0])),
                15 => return map(s, patch_id(), mapping([0, 1])),
                16 => {
                    let value = n % 2 == 0;
                    let tick = json!({"type": "set_on", "id": effect_id(2), "value": value});
                    return edit_effects(s, 1, tick);
                }
                17 => {
                    let value = -(n as f64);
                    let set = json!({"type": "set_param", "id": effect_id(1), "param": "output",
                        "value": value});
                    return edit_effects(s, 1, set);
                }
                _ => TransportAction::ResetAll,
            };
            s.transport(action);
        }
        Act::Audition(kind, n) => match kind {
            0..=3 => drop(audition(s, n)),
            4 | 5 => preview(s, 1 + n % 3),
            // The switch is the app's to send by: it moves nothing that runs, nor what others start.
            8 | 9 => drop(request(s, Request::SetAlwaysAudition { on: kind == 8 })),
            6 => map(s, patch_b(), mapping([3, 2])),
            _ => map(s, patch_b(), mapping([2, 3])),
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
        let looping = with_slices(audio(3, &files[2], 0), &[(secs(1000), 0)], 1);
        let mut ducks = audio(6, &files[1], 1);
        ducks.duck_others.enabled = true;
        ducks.duck_others.db = -9.0;
        let mut stops = audio(7, &files[0], 0);
        // Played from memory.
        if let CueKind::Audio { preload, .. } = &mut stops.kind {
            *preload = true;
        }
        stops.fade_and_stop_others.enabled = true;
        stops.fade_and_stop_others.duration = secs(300);
        vec![
            with_effects(
                then(audio(1, &files[0], 0), ContinueMode::AutoContinue),
                &[trim(1, -3.0), echo(2, 900, 30.0)],
            ),
            audio(2, &files[1], 1),
            with_effects(looping, &[echo(1, 500, 50.0)]),
            with_effects(fade(4, 1, 1200, -20.0), &[trim(1, -15.0)]),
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
                        0 => Act::Show(next(19), u128::from(next(8)) + 1),
                        _ => Act::Audition(next(10), u128::from(next(8)) + 1),
                    })
                    .collect()
            })
            .collect();
        let render = |auditions: bool| {
            let mut s = rig(cues());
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
        for c in HOUSE {
            let (a, b) = (without.channel(c), beside.channel(c));
            let at = a
                .iter()
                .zip(&b)
                .position(|(x, y)| x.to_bits() != y.to_bits());
            assert_eq!(at, None, "seed {seed}, output {c}: {script:?}");
        }
        assert!(!heard(&without, PHONES));
        tried += usize::from(heard(&beside, PHONES));
    }
    assert!(tried > 12, "auditions were heard in {tried} runs of 24");
}

/// Nothing chosen: an audition's sound plays through the cue's own patch, as a start does.
#[test]
fn an_audition_with_nothing_set_plays_its_sound_on_the_shows_outputs() {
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

/// No output chosen: nothing is heard anywhere, the sequence keeps its time, and it takes none of
/// the show's patch slots.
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
    assert_eq!(s.control().free_mixer_patches(), free);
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

/// #692 flow 8: the first cue of a sequence skipped for its output, its post-wait still counts: the
/// cue after it, which needs no output, runs from and to the samples it does in the show.
#[test]
fn a_cue_skipped_for_its_output_leaves_the_rest_of_its_audition_on_time() {
    let a = tone(6000);
    let run = |audition: bool| {
        let mut first = then(audio(1, &a, 0), ContinueMode::AutoContinue);
        first.post_wait = secs(2000);
        let wait = CueKind::Wait {
            duration: secs(1000),
        };
        let mut s = rig(vec![first, then(cue(2, wait), ContinueMode::AutoFollow)]);
        if audition {
            map(&mut s, patch_b(), None);
        }
        s.run(BLOCK);
        let list = list_id();
        s.transport(TransportAction::Go { list, audition });
        let mut states = Vec::new();
        for _ in 0..70 {
            s.run(BLOCK);
            let engine = s.control().engine();
            states.push(match audition {
                true => engine.audition_state(id(2)),
                false => engine.state(id(2)),
            });
        }
        (s, states)
    };
    let ((mut tried, times), (_, shown)) = (run(true), run(false));
    assert!(shown.contains(&CueState::Running) && shown.last() == Some(&CueState::Idle));
    assert_eq!(times, shown);
    assert!(!heard(&tried, HOUSE) && !heard(&tried, PHONES));
    let told = notices(&tried.take_outbound());
    assert_eq!(told, vec!["audition_output_unusable"]);
}

/// While always audition is on, a patch auditions are sent to that plays nowhere is named in the
/// warnings, once for all that goes there and with its id, until it plays again. The notice of
/// always audition itself says which kinds go out in the show.
#[test]
fn always_audition_warns_of_an_audition_patch_that_cannot_play() {
    let mut s = rig(vec![]);
    let told = |s: &OfflineShow| -> Vec<(String, Option<PatchId>)> {
        let of = |w: &WireWarning| match w {
            WireWarning::Notice {
                code,
                message,
                patch,
                ..
            } if code.contains("audition") => Some((message.clone(), *patch)),
            _ => None,
        };
        s.control()
            .snapshot()
            .warnings
            .iter()
            .filter_map(of)
            .collect()
    };
    map(&mut s, patch_b(), None);
    s.run(100);
    assert_eq!(told(&s), vec![], "nothing is auditioned");
    request(&mut s, Request::SetAlwaysAudition { on: true });
    s.run(100);
    let phones = "audio goes to \"Phones\"; timecode goes to \"Phones\"";
    let away = "audio and timecode go to \"Phones\": it has no device on this computer";
    let on = (phones.to_owned(), None);
    assert_eq!(told(&s), vec![on.clone(), (away.into(), Some(patch_b()))]);
    map(&mut s, patch_b(), mapping([2, 3]));
    s.run(100);
    assert_eq!(told(&s), vec![on]);
    for row in [
        AuditionRow::Midi {
            value: AuditionOutput::Unchanged,
        },
        AuditionRow::Network {
            value: AuditionOutput::Unchanged,
        },
    ] {
        let setting = WorkspaceSetting::Audition { row };
        command(&mut s, Command::SetWorkspaceSetting { setting });
    }
    s.run(100);
    let some = format!("still going out in the show: MIDI, network; {phones}");
    assert_eq!(told(&s), vec![(some, None)]);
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
                s.transport(TransportAction::PANIC);
                RATE as usize / 10
            }
            1 => {
                s.transport(TransportAction::PANIC);
                s.transport(TransportAction::PANIC);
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

/// The first doc and a second one of `cues` each, on a mixer with room for `voices` of the show, a
/// pair of outputs a doc and one for the headphones of both. The show's patches have every slot.
fn two_docs(cues: impl Fn() -> Vec<Cue>, voices: usize) -> (OfflineShow, [DocId; 2]) {
    let doc = |n: u128| {
        let mut ws = workspace(cues());
        ws.id = openlab_core::WorkspaceId(uuid::Uuid::from_u128(n));
        let mut patch = ws.patches[0].clone();
        patch.id = patch_b();
        ws.patches.push(patch);
        ws.settings.audition = to_phones();
        ws
    };
    let (first, second) = (doc(1), doc(2));
    let mut c = config(&first);
    c.devices = vec![DeviceInfo {
        name: "Offline".into(),
        output_channels: 6,
    }];
    for (ws, on) in [(&first, [0, 1]), (&second, [2, 3])] {
        for (patch, on) in [(patch_id(), on), (patch_b(), [4, 5])] {
            let on = mapping(on).unwrap();
            c.machine.set_patch_mapping(ws.id, patch, on).unwrap();
        }
    }
    c.mixer_patches = 4;
    c.streamer.after_prepare = at_once;
    let mut m = mixer_config();
    (m.output_channels, m.patches, m.max_voices) = (6, 4, voices);
    let mut s = OfflineShow::new(first, m, c).unwrap();
    let one = s.control().doc_ids()[0];
    let two = s.open_doc(DocSource::Workspace(Box::new(second))).unwrap();
    s.settle_media();
    (s, [one, two])
}

fn started(s: &OfflineShow, doc: DocId, cues: impl IntoIterator<Item = u128>) -> bool {
    let view = s.control().doc(doc).unwrap();
    (cues.into_iter()).all(|n| view.engine().state(id(n)) == CueState::Running)
}

/// Forty cues auditioned in one workspace, more than may be at once: those past it are refused with
/// a notice, and a GO in the other workspace has all the voices there are.
#[test]
fn auditions_of_another_workspace_leave_the_show_its_voices() {
    let a = tone(8000);
    let (mut s, [one, two]) = two_docs(|| (1..=40).map(|n| audio(n, &a, 0)).collect(), 4);
    s.take_outbound();
    for n in 1..=40 {
        let (cue, audition) = (id(n), true);
        s.transport_doc(two, TransportAction::Preview { cue, audition });
    }
    let refused = notices(&s.take_outbound());
    s.run(800);
    let auditioning =
        |s: &OfflineShow| s.control().doc(two).unwrap().engine().auditioning().count();
    let before = auditioning(&s);
    for n in 1..=4 {
        let (cue, audition) = (id(n), false);
        s.transport_doc(one, TransportAction::Start { cue, audition });
    }
    s.run(800);
    assert!(started(&s, one, 1..=4));
    assert_eq!(refused, vec!["audition_failed"; 24]);
    assert_eq!((before, auditioning(&s)), (16, 16), "none ended for it");
}

/// Auditions fading out still hold their voices: a GO right after they are stopped has its own.
#[test]
fn auditions_fading_out_leave_the_show_its_voices() {
    let a = tone(8000);
    let cues = (1..=20).map(|n| audio(n, &a, 0)).collect();
    let mut s = rig_with(cues, to_phones(), (4, 256));
    for n in 1..=20 {
        preview(&mut s, n);
    }
    s.run(800);
    s.transport(TransportAction::StopPreview { cue: None });
    for n in 1..=4 {
        start(&mut s, n);
    }
    s.run(BLOCK * 2);
    let doc = s.control().doc_ids()[0];
    assert!(started(&s, doc, 1..=4));
}

/// The voice a seek of a show cue is to swap in is not one an audition can take meanwhile.
#[test]
fn an_audition_during_a_seek_leaves_the_show_the_voice_it_moves_to() {
    let a = tone(8000);
    let cues = (1..=6).map(|n| audio(n, &a, 0)).collect();
    let mut s = rig_with(cues, to_phones(), (2, 256));
    start(&mut s, 1);
    s.run(800);
    for n in 2..=5 {
        audition(&mut s, n);
    }
    let position = secs(4000);
    s.transport(TransportAction::Seek {
        cue: id(1),
        position,
    });
    audition(&mut s, 6);
    s.run(1600);
    let doc = s.control().doc_ids()[0];
    assert!(started(&s, doc, [1]));
    assert_eq!(s.control().engine().auditioning().count(), 5);
}

/// With an audition playing nowhere, the show can still use every patch it could: the last slot
/// goes to a patch added meanwhile, and a cue on it plays.
#[test]
fn a_silent_audition_leaves_the_show_every_patch() {
    let a = tone(8000);
    let mut s = rig_with(vec![audio(1, &a, 0), audio(2, &a, 0)], nowhere(), (64, 256));
    let free = s.control().free_mixer_patches();
    audition(&mut s, 1);
    s.run(400);
    let mut last = None;
    for n in 0..free {
        let mut patch = s.control().workspace().patches[0].clone();
        patch.id = PatchId(uuid::Uuid::from_u128(0xA0 + n as u128));
        last = Some(patch.id);
        command(&mut s, Command::AddPatch { index: 2, patch });
        map(&mut s, last.unwrap(), mapping([0, 1]));
    }
    assert_eq!(s.control().free_mixer_patches(), 0);
    edit(&mut s, 2, |k| {
        if let CueKind::Audio { patch, .. } = k {
            *patch = last.unwrap();
        }
    });
    let from = s.channel(0).len();
    start(&mut s, 2);
    s.run(800);
    assert_eq!(s.control().engine().state(id(2)), CueState::Running);
    assert!(s.channel(0)[from..].iter().any(|x| *x != 0.0));
    assert_eq!(
        s.control().engine().audition_state(id(1)),
        CueState::Running
    );
}

/// A patch an audition plays through is deleted and its slot given to another at once: the
/// audition is cut on that sample, and not a frame of it is heard where the slot goes now.
#[test]
fn an_audition_is_cut_before_its_slot_is_another_patchs() {
    for ringing in [false, true] {
        cut_before_the_slot_is_anothers(ringing);
    }
}

/// `ringing`: the audition has been stopped, and only its echoes sound by then.
fn cut_before_the_slot_is_anothers(ringing: bool) {
    let a = tone(8000);
    let mut s = rig(vec![with_effects(audio(1, &a, 0), &[echo(1, 600, 80.0)])]);
    // The show's patches take every slot, so the deleted one's is the next handed out.
    for n in 0..s.control().free_mixer_patches() {
        let mut patch = s.control().workspace().patches[0].clone();
        patch.id = PatchId(uuid::Uuid::from_u128(0xA0 + n as u128));
        command(&mut s, Command::AddPatch { index: 2, patch });
    }
    audition(&mut s, 1);
    s.run(800);
    if ringing {
        let (cue, fade_out) = (id(1), None);
        s.transport(TransportAction::Stop { cue, fade_out });
        s.run(1600);
        assert!(s.control().engine().is_tailing(id(1)));
        assert_eq!(s.control().engine().auditioning().count(), 0);
    }
    let mut patch = s.control().workspace().patches[0].clone();
    patch.id = PatchId(uuid::Uuid::from_u128(0xB0));
    let new = patch.id;
    let swap = vec![
        Command::RemovePatch {
            id: patch_b(),
            even_if_used: false,
        },
        Command::AddPatch { index: 1, patch },
    ];
    command(&mut s, Command::Transaction { commands: swap });
    map(&mut s, new, mapping([0, 1]));
    s.run(800);
    assert!(!heard(&s, HOUSE), "heard in the house, ringing: {ringing}");
    assert_eq!(s.control().engine().auditioning().count(), 0);
    assert!(!s.control().engine().is_tailing(id(1)));
    assert!(s.control().is_idle());
}

/// The show's streams are the show's: with as many cues auditioned as it may have streams, each GO
/// has one, and with all of them in use a cue still auditions.
#[test]
fn auditions_never_use_the_shows_streams() {
    let a = tone(8000);
    let cues = (1..=6).map(|n| audio(n, &a, 0)).collect();
    let mut s = rig_with(cues, to_phones(), (64, 2));
    for n in 1..=3 {
        audition(&mut s, n);
    }
    s.run(800);
    for n in [4, 5] {
        start(&mut s, n);
    }
    audition(&mut s, 6);
    s.run(800);
    let doc = s.control().doc_ids()[0];
    assert!(started(&s, doc, [4, 5]));
    assert_eq!(s.control().engine().auditioning().count(), 4);
    assert_eq!(s.stalls(), 0);
}

/// Nor its slots, of voices and of patches: auditions leave both counts as they were, and a cue
/// still auditions with every voice of the show's in use.
#[test]
fn auditions_never_use_the_shows_slots() {
    let a = tone(8000);
    let cues = (1..=6).map(|n| audio(n, &a, 0)).collect();
    let mut s = rig_with(cues, to_phones(), (2, 256));
    let patches = s.control().free_mixer_patches();
    for n in 1..=3 {
        audition(&mut s, n);
    }
    s.run(800);
    assert_eq!(s.control().free_mixer_patches(), patches);
    for n in [4, 5] {
        start(&mut s, n);
    }
    audition(&mut s, 6);
    s.run(800);
    let doc = s.control().doc_ids()[0];
    assert!(started(&s, doc, [4, 5]));
    assert_eq!(s.control().engine().auditioning().count(), 4);
}

/// A cue's effects are heard of its audition as they are of the show's play, sample for sample:
/// edited, ticked and faded as it plays, and ringing on once it is stopped, unless it is stopped
/// hard.
/// The house hears nothing of it.
#[test]
fn an_audition_is_heard_through_its_cues_effects() {
    let file = tone(20_000);
    let render = |audition: bool, hard: bool| {
        let cue = audio(1, &file, 0);
        let mut s = rig(vec![
            with_effects(cue, &[trim(1, -6.0), echo(2, 1600, 50.0)]),
            with_effects(fade(2, 1, 800, -3.0), &[trim(1, -20.0)]),
        ]);
        let cue = id(1);
        s.transport(TransportAction::Start { cue, audition });
        s.run(3200);
        let set = json!({"type": "set_param", "id": effect_id(1), "param": "output", "value": 3.0});
        edit_effects(&mut s, 1, set);
        s.run(1600);
        s.transport(TransportAction::Start {
            cue: id(2),
            audition,
        });
        s.run(1600);
        edit_effects(
            &mut s,
            1,
            json!({"type": "set_on", "id": effect_id(1), "value": false}),
        );
        s.run(1600);
        edit_effects(
            &mut s,
            1,
            json!({"type": "move", "id": effect_id(2), "index": 0}),
        );
        s.run(1600);
        let at = s.channel(0).len();
        s.transport(match hard {
            true => TransportAction::HardStop { cue },
            false => TransportAction::Stop {
                cue,
                fade_out: None,
            },
        });
        s.run(1200);
        let engine = s.control().engine();
        assert_eq!(engine.is_tailing(cue), !hard);
        assert!(!engine.is_auditioning(cue) && !engine.state(cue).is_active());
        let snapshot = s.control().doc(DocId(0)).unwrap().snapshot();
        let row = snapshot.cue_states.iter().find(|c| c.cue == cue);
        assert_eq!(row.is_some_and(|c| c.tailing), !hard);
        s.run(60_000);
        assert!(!s.control().engine().is_tailing(cue));
        assert!(s.control().is_idle());
        (s, at)
    };
    for hard in [false, true] {
        let ((show, at), (tried, _)) = (render(false, hard), render(true, hard));
        assert!(!heard(&tried, HOUSE));
        for (house, phones) in HOUSE.into_iter().zip(PHONES) {
            assert!(
                same(&show.channel(house), &tried.channel(phones)),
                "{house}, hard {hard}"
            );
        }
        let rings = last_nonzero(&tried.channel(PHONES[0])).unwrap() > at + BLOCK as usize;
        assert_eq!(rings, !hard);
    }
}

/// Auditions with more effects than there is room for beside the show: those past it play without,
/// each told of. The show's effects have all the room they have without auditions, which give theirs
/// up as it needs it, and play on.
#[test]
fn the_effects_of_auditions_take_none_of_the_shows_budget() {
    let a = tone(20_000);
    let halls: Vec<_> = (1..=8).map(|n| effect(n, "reverb", json!({}))).collect();
    let cues = (1..=48).map(|n| with_effects(audio(n, &a, 0), &halls));
    let mut s = rig_with(cues.collect(), to_phones(), (64, 256));
    let told = |s: &mut OfflineShow| {
        let msgs = s.take_outbound();
        let dry = |n: &u128| crate::show::notices(&msgs, id(*n)) == ["effects_over_budget"];
        (1..=48u128).filter(dry).collect::<Vec<_>>()
    };
    for n in 33..=48 {
        audition(&mut s, n);
    }
    s.run(1600);
    assert_eq!(s.control().engine().auditioning().count(), 16);
    let dry = told(&mut s);
    assert!((1..16).contains(&dry.len()), "{dry:?}");
    for n in 1..=32 {
        start(&mut s, n);
    }
    s.run(1600);
    let more = told(&mut s);
    assert!(!more.is_empty(), "the auditions made room");
    assert!(more.iter().all(|n| *n > 32 && !dry.contains(n)), "{more:?}");
    assert_eq!(s.control().engine().auditioning().count(), 16);
    let doc = s.control().doc_ids()[0];
    assert!(started(&s, doc, 1..=32));
}

/// A press that stops several cues at once reaches each wherever it plays, a second Panic of a
/// batch among them.
#[test]
fn a_batch_of_stops_reaches_shows_and_auditions_alike() {
    let a = tone(20_000);
    for panic in [false, true] {
        let mut s = rig((1..=3).map(|n| audio(n, &a, 0)).collect());
        start(&mut s, 1);
        audition(&mut s, 2);
        audition(&mut s, 3);
        s.run(800);
        let stop = |n| match panic {
            true => TransportAction::PanicCue { cue: id(n) },
            false => TransportAction::HardStop { cue: id(n) },
        };
        let actions: Vec<_> = [1, 2].map(stop).into();
        let batch = TransportAction::Batch { actions };
        s.transport(batch.clone());
        if panic {
            s.transport(batch);
        }
        s.run(BLOCK);
        let engine = s.control().engine();
        assert!(!engine.state(id(1)).is_active(), "panic {panic}");
        let left: Vec<_> = engine.auditioning().collect();
        assert_eq!(left, [id(3)], "panic {panic}");
    }
}

/// A list started by its own trigger is the show: its cue leaves its audition for the house, and
/// the list's second trigger, which stops what runs in it, leaves another audition be. An auditioned
/// GoTo cue takes GO to its target's list as one in the show does, also where the target stood by.
#[test]
fn a_lists_trigger_acts_on_the_show_and_a_goto_moves_the_active_list() {
    let a = tone(20_000);
    let list = list_id();
    let mut s = rig(vec![audio(1, &a, 0), audio(2, &a, 0)]);
    let property = CueProperty::SecondTrigger {
        value: openlab_core::SecondTrigger::HardStop,
    };
    command(&mut s, Command::SetCueListProperty { id: list, property });
    audition(&mut s, 1);
    audition(&mut s, 2);
    s.run(800);
    s.transport(TransportAction::StartList { list });
    s.run(800);
    let engine = s.control().engine();
    assert_eq!(engine.state(id(1)), CueState::Running);
    assert_eq!(engine.auditioning().collect::<Vec<_>>(), [id(2)]);
    s.transport(TransportAction::StartList { list });
    s.run(800);
    let engine = s.control().engine();
    assert_eq!(engine.state(id(1)), CueState::Idle);
    assert_eq!(engine.auditioning().collect::<Vec<_>>(), [id(2)]);

    for (audition, stood_by) in [(false, 4), (true, 4), (false, 3), (true, 3)] {
        let target = Some(id(3));
        let mut ws = workspace(vec![cue(1, CueKind::GoTo { target }), audio(2, &a, 0)]);
        let mut other = ws.cue_lists[0].clone();
        other.id = openlab_core::CueListId(uuid::Uuid::from_u128(951));
        other.cues = vec![audio(3, &a, 0), audio(4, &a, 0)];
        let to = other.id;
        ws.cue_lists.push(other);
        let mut s = show(ws);
        let active = |s: &OfflineShow| s.control().doc(DocId(0)).unwrap().snapshot().active_list;
        assert_eq!(active(&s), Some(list));
        s.transport(TransportAction::SetPlayhead {
            list: to,
            cue: Some(id(stood_by)),
        });
        s.transport(TransportAction::SetPlayhead {
            list,
            cue: Some(id(2)),
        });
        assert_eq!(active(&s), Some(list));
        let cue = id(1);
        s.transport(TransportAction::Start { cue, audition });
        s.run(BLOCK);
        assert_eq!(s.control().engine().playhead(to), Some(id(3)));
        assert_eq!(active(&s), Some(to), "{audition} {stood_by}");
    }
}

/// Two workspaces open, their shows short of voices and with every patch slot in use: whatever is
/// auditioned in either, each start, seek and stop of both shows gets exactly what it gets without,
/// refusals included, and both houses hear the same samples.
#[test]
fn every_start_of_two_shows_gets_what_it_gets_without_auditions() {
    let files = [tone(4000), tone(5000), tone(2500)];
    let cues = || {
        let looping = with_slices(audio(3, &files[2], 0), &[(secs(600), 0)], 1);
        let mut list = vec![
            then(audio(1, &files[0], 0), ContinueMode::AutoContinue),
            audio(2, &files[1], 1),
            looping,
            fade(4, 1, 1200, -20.0),
            audio(5, &files[1], 0),
            audio(6, &files[0], 1),
        ];
        list.extend((7..=16).map(|n| audio(n, &files[1], (n % 2) as u32)));
        list
    };
    let (mut short, mut full) = (0, 0);
    for seed in 1..=16u64 {
        let mut rng = seed;
        let mut next = |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) % n
        };
        // Each: the show's or an audition, the doc, what, the cue.
        let script: Vec<Vec<(bool, usize, u64, u128)>> = (0..30)
            .map(|_| {
                (0..next(6))
                    .map(|_| {
                        let (doc, n) = (next(2) as usize, u128::from(next(16)) + 1);
                        (next(3) == 0, doc, next(12), n)
                    })
                    .collect()
            })
            .collect();
        let render = |auditions: bool| {
            let (mut s, docs) = two_docs(cues, 5);
            let mut states = Vec::new();
            let mut refused = 0;
            for acts in &script {
                for &(show, doc, what, n) in acts {
                    let (doc, cue, audition) = (docs[doc], id(n), !show);
                    if audition && !auditions {
                        continue;
                    }
                    let active = {
                        let view = s.control().doc(doc).unwrap();
                        view.engine().state(cue).is_active()
                    };
                    let action = match what {
                        0..=5 => TransportAction::Start { cue, audition },
                        _ if audition => TransportAction::Preview { cue, audition },
                        6 if active => TransportAction::Scrub {
                            cue,
                            to: secs(700),
                            of: ScrubOf::Action,
                        },
                        7 if active => TransportAction::Seek {
                            cue,
                            position: secs(700),
                        },
                        8 => TransportAction::HardStop { cue },
                        9 => TransportAction::StopAll,
                        10 => TransportAction::PANIC,
                        _ => TransportAction::Start { cue, audition },
                    };
                    s.transport_doc(doc, action);
                }
                s.run(BLOCK * 4);
                states.push(docs.map(|doc| {
                    let view = s.control().doc(doc).unwrap();
                    view.engine().cue_states().collect::<Vec<_>>()
                }));
                refused += notices(&s.take_outbound())
                    .iter()
                    .filter(|code| *code == "audition_failed")
                    .count();
            }
            assert_eq!(s.stalls(), 0);
            (s, states, refused)
        };
        let ((alone, states, _), (beside, same_states, refused)) = (render(false), render(true));
        for (step, (a, b)) in states.iter().zip(&same_states).enumerate() {
            assert_eq!(a, b, "seed {seed}, step {step}: {script:?}");
        }
        for c in 0..4 {
            assert!(
                same(&alone.channel(c), &beside.channel(c)),
                "seed {seed}, {c}"
            );
        }
        let broken = |s: &(CueId, CueState)| s.1 == CueState::Broken;
        short += usize::from(states.iter().flatten().flatten().any(broken));
        full += refused;
    }
    assert!(short > 4, "the shows were short of voices in {short} runs");
    assert!(full > 0, "the auditions never had all of theirs");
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
    // In a new show the row is on nothing, while the same cue sounds in the show.
    for (outputs, sounds) in [(to_phones(), true), (AuditionOutputs::default(), false)] {
        let mut shown = rig_with(ltc(), outputs, (64, 256));
        start(&mut shown, 1);
        shown.run(1600);
        assert!(heard(&shown, HOUSE));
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

/// An audition's voices are stopped as the show's are when a new one is on its way: a seek of an
/// audition, then Hard Stop All or a double Panic on each block around the swap. Neither the
/// house nor the phones sound on.
#[test]
fn a_stop_as_a_seek_gives_an_audition_a_new_voice_silences_it() {
    let a = tone(40_000);
    for hard in [false, true] {
        for blocks in 0..6 {
            for paused in [false, true] {
                let mut s = rig(vec![audio(1, &a, 0)]);
                audition(&mut s, 1);
                s.run(1600);
                s.transport(TransportAction::Seek {
                    cue: id(1),
                    position: 2.0,
                });
                s.run(blocks * BLOCK);
                if paused {
                    s.transport(TransportAction::PauseAll);
                    s.run(3 * BLOCK);
                    s.transport(TransportAction::ResumeAll);
                    s.run(BLOCK);
                }
                assert!(heard(&s, [2, 3]), "the audition plays");
                if hard {
                    s.transport(TransportAction::HardStopAll);
                } else {
                    s.transport(TransportAction::PANIC);
                    s.transport(TransportAction::PANIC);
                }
                let from = (s.now() + BLOCK) as usize;
                s.run(2400);
                for c in 0..4 {
                    let on = last_nonzero(&s.channel(c)[from..]);
                    assert_eq!(on, None, "{hard} {blocks} {paused}: output {c}");
                }
            }
        }
    }
}

/// A cue auditioned and one previewed for the audition follow an edit of the rate at once, on the
/// audition's outputs; the same cue started in the show plays at it from its start.
#[test]
fn an_audition_and_its_preview_follow_an_edit_of_the_rate() {
    let long = wav(&ramp(20 * RATE as usize));
    for previewed in [false, true] {
        let mut s = rig(vec![audio(1, &long, 0)]);
        match previewed {
            true => preview(&mut s, 1),
            false => {
                audition(&mut s, 1);
            }
        }
        s.run(u64::from(RATE));
        let value = json!({ "rate": 2.0 });
        let request = s.request_id();
        s.send(ClientMessage::Command {
            id: request,
            command: Box::new(Command::SetCueProperty {
                id: id(1),
                property: CueProperty::KindFields {
                    value: value.as_object().cloned().unwrap(),
                },
            }),
            coalesce: None,
        });
        s.run(u64::from(RATE) / 4);
        let ch = s.channel(2);
        let i = ch.len() - 100;
        let speed = f64::from(ch[i + 40] - ch[i - 40]) * 1_048_576.0 / 80.0;
        assert!((speed - 2.0).abs() < 0.05, "previewed {previewed}: {speed}");
        assert!(!heard(&s, [0, 1]), "in the house");
    }
}

/// A live rate reaches a cue that auditions as it does one in the show, playing and in its pre-wait.
#[test]
fn a_live_rate_reaches_an_audition() {
    let path = wav(&ramp(20 * RATE as usize));
    let mut waits = audio(2, &path, 1);
    waits.pre_wait = 0.5;
    let mut s = rig(vec![audio(1, &path, 0), waits]);
    let live = |s: &mut OfflineShow, n: u128| {
        let address = format!("/cue/{n}/rate/live");
        crate::video_effects::remote(s.control_mut(), &address, &[2.0]);
        let told = crate::video_effects::remote(s.control_mut(), &address, &[]);
        assert_eq!(told, Some(json!(2.0)));
    };
    audition(&mut s, 1);
    s.run(1_000);
    let went = s.now() as usize;
    audition(&mut s, 2);
    s.run(1_000);
    live(&mut s, 1);
    live(&mut s, 2);
    s.run(6_000);
    let one = s.channel(2);
    assert!((crate::playback_rate::speed_at(&one, one.len() - 100) - 2.0).abs() < 0.02);
    let two = s.channel(3);
    let at = first_nonzero(&two).unwrap();
    assert!(at.abs_diff(went + 4_000) <= 2, "at {at}, asked at {went}");
    crate::playback_rate::plays_at(&two, at + 40, two.len(), 80.0, 2.0);
    assert!(!heard(&s, [0, 1]), "not in the house");
}
