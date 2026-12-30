// SPDX-License-Identifier: GPL-3.0-or-later

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

//! Blend modes and effects of pictures on their way to the stage host (VID-10): what the control
//! loop writes on the link through every path that loads, edits, fades or sends a picture again,
//! and what it says when they are not drawn. The stage host is a shell stand-in that opens every
//! picture at once and says of effects what the test has it say; what a real one would draw is
//! worked out from the lines it was sent, as docs/protocol.md reads them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::devices::{DEV2, DEV2_NAME, map_patch, two_device_show_of};
use crate::playback_rate::{frame, heard_at, plays_at, progress, set_fields};
use crate::show::process::shell;
use crate::show::*;
use openlab_core::protocol::{
    ClientMessage, DocId, LogLevel, Outcome, RequestId, ServerMessage, TransportAction, WireWarning,
};
use openlab_core::stage_link::{EffectsState, FromStage, LINK_VERSION, ToStage, encode};
use openlab_core::video_probe::{ProbeReport, StillFormat, VideoCodec};
use openlab_core::{
    BlendMode, Command, ContinueMode, Cue, CueKind, CueProperty, CueState, Effect, EffectId,
    Effects, GroupMode, Medium, PictureLook, PictureParam, PictureRamp, PlayCount, Stage, StageId,
    Workspace,
};
use openlab_engine::control::offline::OfflineShow;
use openlab_engine::control::{Control, ControlConfig, Inbox, OscAnswer, reply_channel};
use openlab_engine::osc::{Here, OverrideSwitch, parse_address};
use openlab_engine::stage::{StageHostConfig, WriterGate};
use serde_json::json;
use uuid::Uuid;

/// The stand-in: `$1` is a directory holding its `hello` answer and what it says next (`say`).
/// Each says its own pid for the 7 there, so a test sees that another is up though both its
/// going and the next one's `hello` are read at once. On Windows `$$` is the shell's own count,
/// not the system's pid, which stands under it in `/proc`.
pub(crate) const HOST: &str = r#"
me=$$; [ -r "/proc/$$/winpid" ] && read -r me < "/proc/$$/winpid"
while IFS= read -r line; do
  case "$line" in
    '{"type":"hello"'*) sed "s/\"pid\":7,/\"pid\":$me,/" "$1/hello" ;;
    '{"type":"load"'*) id=${line#*'"picture":'}
      printf '{"type":"picture_opened","picture":%s}\n' "${id%%,*}" ;;
    '{"type":"ping"'*) seq=${line#*'"seq":'}
      printf '{"type":"pong","seq":%s\n' "$seq" ;;
    '{"type":"test_card"'*) cat "$1/say" ;;
    '{"type":"hang"'*) [ -e "$1/hangs" ] && exec sleep 600; exit 101 ;;
    '{"type":"quit"'*) exit 0 ;;
  esac
done
"#;

/// Has the stand-in of `dir` say `text` at the next test card. The file is replaced whole: the stand-in
/// can still be reading the one before for its end, and would go on with the end of this one.
pub(crate) fn next_words(dir: &Path, text: impl AsRef<[u8]>) {
    let new = dir.join("say.new");
    std::fs::write(&new, text).unwrap();
    std::fs::rename(&new, dir.join("say")).unwrap();
}

pub(crate) struct Rig {
    pub(crate) s: OfflineShow,
    gate: WriterGate,
    clock: HandClock,
    dir: tempfile::TempDir,
    markers: u64,
}

pub(crate) fn stage_id() -> StageId {
    StageId(Uuid::from_u128(0x5_0001))
}

fn fx(n: u128) -> EffectId {
    EffectId(Uuid::from_u128(n))
}

fn effects(list: serde_json::Value) -> Effects {
    serde_json::from_value(list).unwrap()
}

/// Colour effect `n` with this saturation and brightness.
fn colour(n: u128, saturation: f64, brightness: f64) -> serde_json::Value {
    json!({ "id": fx(n), "kind": "colour",
            "params": { "saturation": saturation, "brightness": brightness } })
}

fn invert(n: u128, on: bool) -> serde_json::Value {
    json!({ "id": fx(n), "kind": "invert", "on": on })
}

fn look(mode: BlendMode, list: serde_json::Value) -> PictureLook {
    PictureLook {
        blend_mode: mode,
        picture_effects: effects(list),
    }
}

pub(crate) fn text_cue(n: u128, look: PictureLook) -> Cue {
    let style = openlab_core::TextStyle {
        text: format!("cue {n}"),
        ..Default::default()
    };
    cue(
        n,
        CueKind::Text {
            picture: Box::new(look),
            stage: Some(stage_id()),
            geometry: Default::default(),
            style: Box::new(style),
        },
    )
}

/// A Video cue of `path` with colour effect 1 of its picture and these of its sound.
pub(crate) fn video_cue(n: u128, path: &Path, sound: serde_json::Value) -> Cue {
    let kind = json!({
        "type": "video", "media": path, "stage": stage_id(), "patch": patch_id(),
        "picture_effects": [colour(1, 1.0, 0.0)], "effects": sound,
    });
    let mut kind: CueKind = serde_json::from_value(kind).unwrap();
    // Heard as an Audio cue on output 1 is.
    let CueKind::Audio { levels: heard, .. } = audio(n, path, 0).kind else {
        panic!("another kind")
    };
    *kind.levels_mut().unwrap() = *heard;
    cue(n, kind)
}

/// A movie with sound, half a second of it.
pub(crate) fn movie() -> PathBuf {
    let sound = include_bytes!("../../../audio/tests/fixtures/tone.m4a");
    file("m4a", sound)
}

/// Fade cue `n` of cue 1's colour effect 1: its saturation to `to` over `seconds`.
fn fade(n: u128, to: f64, seconds: f64) -> Cue {
    let mut c = crate::live_levels::master_fade(n, 1, (seconds * f64::from(RATE)) as u64, 0.0);
    let CueKind::Fade {
        picture_effects,
        levels,
        ..
    } = &mut c.kind
    else {
        panic!("another kind")
    };
    levels.master_db = None;
    **picture_effects = effects(json!([{ "id": fx(1), "kind": "colour",
        "params": { "saturation": to }, "fade": ["saturation"] }]));
    c
}

/// A movie (`m4a`: its sound is real, 1 s; `mp4`: 4 s) or a still, as its name says, once its file is
/// not gated.
pub(crate) fn probe(path: &Path) -> Result<ProbeReport, openlab_audio::MediaError> {
    gated_open(path);
    let named = |name: &str| path.extension().is_some_and(|e| e == name);
    if named("m4a") || named("mp4") {
        return Ok(ProbeReport::Video {
            codec: VideoCodec::H264,
            width: 64,
            height: 64,
            fps: 25.0,
            duration: if named("mp4") { 4.0 } else { 1.0 },
        });
    }
    Ok(ProbeReport::Still {
        format: StillFormat::Png,
        width: 64,
        height: 64,
    })
}

pub(crate) fn line(message: &FromStage) -> String {
    encode(message).unwrap()
}

fn status(picture: Option<u64>, state: EffectsState, reason: Option<&str>) -> String {
    line(&FromStage::EffectsStatus {
        picture,
        state,
        reason: reason.map(str::to_owned),
    })
}

/// `cues` with one stage, and an engine whose stage host is the stand-in in `dir`.
fn staged(
    cues: Vec<Cue>,
    dir: &Path,
    draws: bool,
    more: &str,
    gate: &WriterGate,
    clock: &HandClock,
) -> (Workspace, ControlConfig) {
    let hello = line(&FromStage::Hello {
        version: LINK_VERSION,
        pid: 7,
        video: true,
        effects: draws,
        memory: Some(8 << 30),
    });
    std::fs::write(dir.join("hello"), hello + more).unwrap();
    let mut ws = workspace(cues);
    ws.stages = vec![Stage::new(stage_id(), "Stage", 640, 360)];
    let mut host = StageHostConfig::new(shell());
    host.args = ["-c", HOST, "sh", dir.to_str().unwrap()]
        .map(str::to_owned)
        .to_vec();
    host.writer_gate = Some(gate.clone());
    clock.drive(&mut host);
    let mut c = config(&ws);
    c.clock = HandClock::epoch(&[clock]);
    c.stage_host = Some(host);
    c.picture_probe = Some(probe);
    (ws, c)
}

/// Whether the stage host that is up was asked to draw effects.
fn asked(rig: &mut Rig) -> bool {
    match rig.sent()[0] {
        ToStage::Hello { effects, .. } => effects,
        ref other => panic!("{other:?}"),
    }
}

fn hellos(gate: &WriterGate) -> usize {
    let lines = gate.written();
    lines.iter().filter(|l| l.contains("\"hello\"")).count()
}

/// The messages written since the last `hello`, it first.
fn since_hello(gate: &WriterGate) -> Vec<ToStage> {
    let lines = gate.written();
    let from = lines.iter().rposition(|l| l.contains("\"hello\"")).unwrap();
    lines[from..]
        .iter()
        .map(|l| openlab_core::stage_link::decode_to_stage(l.as_bytes()).unwrap())
        .collect()
}

impl Rig {
    /// A show of `cues` with a stage host whose `hello` says whether it draws effects, and that
    /// (if it does) it has built them.
    pub(crate) fn new(cues: Vec<Cue>, draws: bool) -> Self {
        let built = status(None, EffectsState::Drawn, None);
        Self::saying(cues, draws, if draws { &built } else { "" })
    }

    fn saying(cues: Vec<Cue>, draws: bool, more: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (gate, clock) = (WriterGate::default(), HandClock::new());
        let (ws, c) = staged(cues, dir.path(), draws, more, &gate, &clock);
        let mut rig = Self {
            s: show_with(ws, c),
            gate,
            clock,
            dir,
            markers: 0,
        };
        rig.up();
        rig
    }

    fn up(&mut self) {
        assert!(self.s.wait_for(|c| c.stage_host_pid().is_some()));
    }

    /// Has the stage host write `text`, and waits until the control thread has read it.
    fn say(&mut self, text: &str) {
        self.markers += 1;
        // A display named for this call, read after the rest.
        let name = format!("said {}", self.markers);
        let after = line(&FromStage::Displays {
            displays: vec![openlab_core::stage_link::Display {
                id: "D".into(),
                name: name.clone(),
                width: 640,
                height: 360,
                fps: 60,
                main: true,
            }],
        });
        next_words(self.dir.path(), text.to_owned() + &after);
        self.s.control().send_stage_picture(ToStage::TestCard {
            stage: stage_id(),
            frame: 1,
        });
        assert!(
            self.s
                .wait_for(|c| c.displays().iter().any(|d| d.name == name))
        );
    }

    /// The stage host crashes, and the next is up.
    pub(crate) fn crash(&mut self) {
        let before = self.hellos();
        self.s.control_mut().hang_stage_host();
        let gate = self.gate.clone();
        assert!(self.s.wait_for(|_| hellos(&gate) > before));
        self.up();
    }

    /// Whether the stage host that is up has been played a picture with a blend mode or effects.
    fn shows_seen(&mut self) -> bool {
        let sent = self.sent();
        let played = |id| {
            (sent.iter()).any(|m| matches!(m, ToStage::Play { picture, .. } if *picture == id))
        };
        (sent.iter()).any(|m| match m {
            ToStage::Load { picture, look, .. } => look.is_seen() && played(*picture),
            _ => false,
        })
    }

    /// Stage hosts started so far.
    fn hellos(&self) -> usize {
        hellos(&self.gate)
    }

    /// Twice 10 s pass, a ping sent and answered after each.
    fn pass(&mut self) {
        for _ in 0..2 {
            let sent = self.clock.pings();
            self.clock.advance(&mut self.s, 10);
            let clock = &self.clock;
            assert!(self.s.wait_for(|_| clock.pings() > sent), "no ping");
            self.say("");
        }
    }

    /// Every message written to the stage host that is up, `hello` first.
    pub(crate) fn sent(&mut self) -> Vec<ToStage> {
        self.markers += 1;
        let picture = (1 << 52) + self.markers;
        self.s
            .control()
            .send_stage_picture(ToStage::Unload { picture });
        let marker = encode(&ToStage::Unload { picture }).unwrap();
        let marker = marker.trim_end();
        let gate = self.gate.clone();
        assert!(
            self.s
                .wait_for(|_| gate.written().iter().any(|l| l == marker))
        );
        since_hello(&self.gate)
    }

    /// The one picture played last on the stage host, as it has it now.
    fn picture(&mut self) -> Picture {
        Picture::last_played(&self.sent())
    }

    /// Per picture, in the order they were loaded: each play and pause, as its sample and the
    /// frames into the action then.
    pub(crate) fn plays_and_pauses(&mut self) -> Vec<Vec<(u64, u64)>> {
        let mut told: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
        for m in self.sent() {
            let (ToStage::Play {
                picture,
                at,
                action,
                ..
            }
            | ToStage::Pause {
                picture,
                at,
                action,
                ..
            }) = m
            else {
                continue;
            };
            let into = (action * f64::from(RATE)).round() as u64;
            told.entry(picture).or_default().push((at, into));
        }
        told.into_values().collect()
    }

    pub(crate) fn edit(&mut self, n: u128, property: CueProperty) {
        self.command(Command::SetCueProperty {
            id: id(n),
            property,
        });
    }

    pub(crate) fn command(&mut self, command: Command) {
        let rid = self.s.request_id();
        let replies = self.s.send(ClientMessage::Command {
            id: rid,
            command: Box::new(command),
            coalesce: None,
        });
        assert!(
            replies.iter().any(|m| matches!(
                m,
                ServerMessage::Result {
                    outcome: Outcome::Ok(_),
                    ..
                }
            )),
            "{replies:?}"
        );
    }

    fn set_effects(&mut self, n: u128, list: serde_json::Value) {
        let (list, value) = (Medium::Picture, effects(list));
        self.edit(n, CueProperty::Effects { list, value });
    }

    /// Codes, texts and cues of the effect notices since the last look, with the log's lines on
    /// them.
    fn told(&mut self) -> Vec<(String, String, Option<u128>)> {
        self.s.run(BLOCK);
        warnings(&self.s.take_outbound())
            .into_iter()
            .filter_map(|w| match w {
                WireWarning::Notice {
                    code, message, cue, ..
                } if code.starts_with("video_effects") => {
                    Some((code, message, cue.map(|c| c.0.as_u128())))
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn state(&self, n: u128) -> CueState {
        self.s.control().engine().state(id(n))
    }
}

/// One picture as a stage host that follows the contract has it.
struct Picture {
    look: PictureLook,
    ramps: BTreeMap<(EffectId, String), Vec<PictureRamp>>,
}

impl Picture {
    fn last_played(sent: &[ToStage]) -> Self {
        let played = (sent.iter().rev())
            .find_map(|m| match m {
                ToStage::Play { picture, .. } => Some(*picture),
                _ => None,
            })
            .expect("a picture played");
        Self::of(played, sent)
    }

    fn of(id: u64, sent: &[ToStage]) -> Self {
        let mut p = Self {
            look: PictureLook::default(),
            ramps: BTreeMap::new(),
        };
        let chain = |l: &PictureLook| -> Vec<_> {
            l.picture_effects.iter().map(|e| (e.id, e.kind())).collect()
        };
        for m in sent {
            match m {
                ToStage::Load { picture, look, .. } if *picture == id => {
                    p.look = look.clone();
                    p.ramps.clear();
                }
                ToStage::Geometry { picture, look, .. } if *picture == id => {
                    if chain(look) != chain(&p.look) {
                        p.ramps.clear();
                    }
                    p.look = look.clone();
                }
                ToStage::EffectRamp {
                    picture,
                    effect,
                    param,
                    ramp,
                    ..
                } if *picture == id => {
                    let of = p.ramps.entry((*effect, param.clone())).or_default();
                    of.push(ramp.clone());
                }
                _ => {}
            }
        }
        p
    }

    fn effect(&self, n: u128) -> Option<&Effect> {
        self.look.picture_effects.get(fx(n))
    }

    /// Colour effect `n`'s saturation on sample `at`.
    fn saturation(&self, n: u128, at: u64) -> f64 {
        let ramps = self.ramps.get(&(fx(n), "saturation".to_owned()));
        if let Some(r) = ramps.and_then(|r| r.iter().rev().find(|r| r.at <= at)) {
            return r.value(at);
        }
        match self.effect(n).and_then(|e| e.param("saturation")) {
            Some(openlab_core::ParamValue::Number(v)) => v,
            other => panic!("{other:?}"),
        }
    }
}

#[track_caller]
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-3, "{a} is not {b}");
}

/// A cue's blend mode and effects reach the stage host with its picture, those openLab does not
/// have left out; a stage host whose `hello` has no effects is sent none of it, its picture plays
/// all the same, and the operator is told once.
#[test]
fn a_look_goes_only_to_a_stage_host_that_draws_effects() {
    let own = json!([colour(1, 0.0, 0.0), invert(2, false)]);
    let mut with_unknown = own.clone();
    with_unknown.as_array_mut().unwrap().push(json!(
        { "id": fx(3), "kind": "made_up", "params": { "x": 1 } }
    ));
    let cues = || {
        vec![
            text_cue(1, look(BlendMode::Multiply, with_unknown.clone())),
            fade(2, 1.0, 1.0),
            text_cue(3, PictureLook::default()),
        ]
    };
    let mut rig = Rig::new(cues(), true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    assert_eq!(rig.picture().look, look(BlendMode::Multiply, own));
    assert_eq!(rig.told(), vec![]);

    let mut rig = Rig::new(cues(), false);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    start(&mut rig.s, 2);
    rig.s.run(4 * BLOCK);
    let p = rig.picture();
    assert!(p.look.is_plain() && p.ramps.is_empty());
    let told = rig.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        (told[0].0.as_str(), told[0].2),
        ("video_effects_unavailable", Some(1))
    );
    rig.set_effects(1, json!([colour(1, 0.5, 0.0)]));
    start(&mut rig.s, 3);
    assert_eq!(rig.told(), vec![], "once a run, and not of a plain cue");
    assert_eq!(rig.state(1), CueState::Running);
}

/// Each edit of a playing cue's look reaches its picture without loading it again: blend mode, a
/// value, a choice, a switch, the order.
#[test]
fn edits_of_a_playing_cues_look_reach_its_picture() {
    let list = json!([colour(1, 1.0, 0.0), invert(2, true)]);
    let mut rig = Rig::new(vec![text_cue(1, look(BlendMode::Normal, list))], true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let value = BlendMode::Screen;
    rig.edit(1, CueProperty::BlendMode { value });
    assert_eq!(rig.picture().look.blend_mode, value);
    let tint = |mode| json!({ "id": fx(4), "kind": "tint", "params": { "mode": mode } });
    for list in [
        json!([colour(1, 0.0, 0.0), invert(2, true)]),
        json!([colour(1, 0.0, 0.0), invert(2, false)]),
        json!([invert(2, false), colour(1, 0.0, 0.0)]),
        json!([invert(2, false), tint(0)]),
        json!([invert(2, false), tint(1)]),
        json!([]),
    ] {
        rig.set_effects(1, list.clone());
        rig.s.run(BLOCK);
        let p = rig.picture();
        assert_eq!(p.look, look(value, list));
        assert!(p.ramps.is_empty(), "no Fade: the look alone says it");
    }
    let loads = (rig.sent().iter())
        .filter(|m| matches!(m, ToStage::Load { .. }))
        .count();
    assert_eq!(loads, 1);
}

/// A look edited while the cue stands by, or is loaded, before its start is the one it starts
/// with; a preview follows edits too.
#[test]
fn an_edit_before_the_start_is_not_lost() {
    let cues = vec![text_cue(1, PictureLook::default())];
    for how in ["standing by", "loaded", "preview"] {
        let mut rig = Rig::new(cues.clone(), true);
        assert!(rig.s.wait_for(|c| c.pictures_primed() == (1, 1)), "{how}");
        match how {
            "loaded" => {
                let load = TransportAction::Load {
                    cue: id(1),
                    at: 0.0,
                };
                rig.s.transport(load);
            }
            "preview" => {
                rig.s.transport(TransportAction::Preview {
                    cue: id(1),
                    audition: false,
                });
                rig.s.run(BLOCK);
            }
            _ => {}
        }
        let list = json!([colour(1, 0.0, 0.0)]);
        rig.set_effects(1, list.clone());
        let value = BlendMode::Add;
        rig.edit(1, CueProperty::BlendMode { value });
        if how != "preview" {
            start(&mut rig.s, 1);
        }
        rig.s.run(BLOCK);
        assert_eq!(rig.picture().look, look(value, list), "{how}");
    }
}

/// A Fade of an effect's number glides it on the stage host from where it is, an edit of the
/// value takes over from there, and a later Fade from there again.
#[test]
fn a_fade_and_an_edit_move_an_effects_number_from_where_it_is() {
    let list = json!([colour(1, 1.0, 0.0)]);
    let cues = vec![
        text_cue(1, look(BlendMode::Normal, list)),
        fade(2, 0.0, 2.0),
        fade(3, 2.0, 1.0),
    ];
    let mut rig = Rig::new(cues, true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let at = start(&mut rig.s, 2);
    rig.s.run_until(at + 8000);
    let p = rig.picture();
    near(p.saturation(1, at + 4000), 0.75);
    near(p.saturation(1, at + 16000), 0.0);
    let now = rig.s.now();
    let was = p.saturation(1, now);
    rig.set_effects(1, json!([colour(1, 1.5, 0.0)]));
    let p = rig.picture();
    near(p.saturation(1, now), was);
    near(p.saturation(1, now + 80), 1.5);
    rig.s.run(1600);
    let at = start(&mut rig.s, 3);
    rig.s.run(BLOCK);
    let p = rig.picture();
    near(p.saturation(1, at), 1.5);
    near(p.saturation(1, at + 4000), 1.75);
}

/// A Fade aimed at a cue list, to silence and stopping it, moves sound alone, though its opacity is
/// ticked: the picture playing there stays as it is on the stage host until the Fade ends, and goes
/// on that sample; one of another list plays on.
#[test]
fn a_fade_that_stops_a_list_takes_its_picture_away_as_it_ends() {
    let list = openlab_core::CueListId(Uuid::from_u128(951));
    let mut down = crate::live_levels::master_fade(3, 1, 16_000, openlab_core::SILENCE_DB);
    if let CueKind::Fade {
        target,
        stop_target_when_done,
        geometry,
        ..
    } = &mut down.kind
    {
        (*target, *stop_target_when_done) = (Some(list.as_target()), true);
        *geometry =
            serde_json::from_value(json!({ "fade_opacity": true, "opacity": 0.0 })).unwrap();
    }
    let mut titled = text_cue(2, PictureLook::default());
    if let CueKind::Text { geometry, .. } = &mut titled.kind {
        geometry.opacity = 0.5;
    }
    let mut rig = Rig::new(vec![text_cue(1, PictureLook::default()), down], true);
    rig.command(Command::AddCueList {
        index: 1,
        id: list,
        name: "Effects".into(),
    });
    let (parent, index) = (None, 0);
    rig.command(Command::AddCue {
        at: openlab_core::Position {
            list,
            parent,
            index,
        },
        cue: titled,
        auto_number: false,
    });
    for n in [1, 2] {
        start(&mut rig.s, n);
        rig.s.run(BLOCK);
    }
    let shown = |sent: &[ToStage], n: u128| {
        let named = |m: &ToStage| match m {
            ToStage::Load {
                picture,
                text: Some(text),
                ..
            } if text.text == format!("cue {n}") => Some(*picture),
            _ => None,
        };
        sent.iter().rev().find_map(named).expect("a picture")
    };
    let at = start(&mut rig.s, 3);
    rig.s.run_until(at + 15_600);
    let sent = rig.sent();
    let (other, titled) = (shown(&sent, 1), shown(&sent, 2));
    let moved = |m: &&ToStage| matches!(m, ToStage::Ramp { .. } | ToStage::Stop { .. });
    assert_eq!(sent.iter().find(moved), None);
    assert_eq!(rig.state(2), CueState::Running);
    let stops = |sent: &[ToStage]| -> Vec<(u64, u64)> {
        let stop = |m: &ToStage| match m {
            ToStage::Stop { picture, at, .. } => Some((*picture, *at)),
            _ => None,
        };
        sent.iter().filter_map(stop).collect()
    };
    rig.s.run_until(at + 16_400);
    let stopped = stops(&rig.sent());
    assert_eq!(stopped, [(titled, at + 16_000)], "not {other}");
    assert_eq!(rig.state(2), CueState::Idle);
    assert_eq!(rig.state(1), CueState::Running);
}

/// Effects added, moved or removed under a running Fade: it goes on from where it is, and an
/// effect removed and put back has its cue's own value, on this side (a stage host started after)
/// as on the stage host's.
#[test]
fn a_changed_list_keeps_the_fades_of_what_stays_and_drops_the_rest() {
    let list = json!([colour(1, 1.0, 0.0)]);
    let cues = vec![
        text_cue(1, look(BlendMode::Normal, list.clone())),
        fade(2, 0.0, 2.0),
    ];
    let mut rig = Rig::new(cues, true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let at = start(&mut rig.s, 2);
    rig.s.run_until(at + 8000);
    rig.set_effects(1, json!([invert(2, true), colour(1, 1.0, 0.0)]));
    let p = rig.picture();
    for t in (at + 8000..at + 9000).step_by(16) {
        near(p.saturation(1, t), 1.0 - (t - at) as f64 / 16000.0);
    }
    // Nor does a frame drawn before the ramps sent after the list show the cue's own value.
    match p.effect(1).and_then(|e| e.param("saturation")) {
        Some(openlab_core::ParamValue::Number(v)) => assert!((v - 0.5).abs() < 0.02, "{v}"),
        other => panic!("{other:?}"),
    }
    near(p.saturation(1, at + 16000), 0.0);
    // A value edited with the list is the edit's, not the Fade's.
    rig.set_effects(1, json!([colour(1, 2.0, 0.0), invert(2, true)]));
    rig.s.run(BLOCK);
    near(rig.picture().saturation(1, rig.s.now()), 2.0);
    let at = start(&mut rig.s, 2);
    rig.s.run_until(at + 8000);
    near(rig.picture().saturation(1, at + 8000), 1.0);
    rig.set_effects(1, json!([invert(2, true)]));
    rig.s.run(BLOCK);
    rig.set_effects(1, list);
    rig.s.run(BLOCK);
    let now = rig.s.now();
    near(rig.picture().saturation(1, now), 1.0);
    rig.crash();
    let p = rig.picture();
    near(p.saturation(1, now), 1.0);
    assert!(p.ramps.is_empty());
}

/// A stage host that starts again mid-Fade is given the look and the Fade, which goes on.
#[test]
fn a_restarted_stage_host_has_the_effects_where_the_fade_has_them() {
    let list = json!([colour(1, 1.0, 0.0)]);
    let cues = vec![
        text_cue(1, look(BlendMode::Multiply, list.clone())),
        fade(2, 0.0, 2.0),
    ];
    let mut rig = Rig::new(cues, true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let at = start(&mut rig.s, 2);
    rig.s.run_until(at + 8000);
    rig.crash();
    let p = rig.picture();
    assert_eq!(p.look, look(BlendMode::Multiply, list));
    near(p.saturation(1, at + 8000), 0.5);
    near(p.saturation(1, at + 12000), 0.25);
    rig.s.run_until(at + 16000 + BLOCK);
    assert_eq!(rig.state(2), CueState::Idle, "the Fade carried on");
    near(rig.picture().saturation(1, at + 16000), 0.0);
}

/// A pause of the Fade holds the number where it is and a resume moves it on from there.
#[test]
fn a_pause_holds_an_effects_faded_number_and_a_resume_moves_it_on() {
    let list = json!([colour(1, 1.0, 0.0)]);
    let cues = vec![
        text_cue(1, look(BlendMode::Normal, list)),
        fade(2, 0.0, 2.0),
    ];
    let mut rig = Rig::new(cues, true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let at = start(&mut rig.s, 2);
    rig.s.run_until(at + 8000);
    rig.s.transport(TransportAction::Pause { cue: id(2) });
    rig.s.run(8000);
    let held = rig.picture().saturation(1, rig.s.now());
    assert!((0.48..=0.5).contains(&held), "{held}");
    rig.s.transport(TransportAction::Resume { cue: id(2) });
    rig.s.run(4000);
    let later = rig.picture().saturation(1, rig.s.now());
    assert!((later - (held - 0.25)).abs() < 0.01, "{held}, then {later}");
}

/// A Video cue whose sound and picture have an effect of the same id: only the picture's value
/// goes to the stage host, and an edit of the sound's says nothing to it.
#[test]
fn a_sounds_effect_with_the_same_id_never_moves_the_picture() {
    let delay =
        |ms: f64| effects(json!([{ "id": fx(1), "kind": "delay", "params": { "time": ms } }]));
    let target = video_cue(1, &file("png", b"a still"), json!(delay(100.0)));
    let mut both = fade(2, 0.0, 1.0);
    let CueKind::Fade { effects: own, .. } = &mut both.kind else {
        panic!("another kind")
    };
    **own = delay(500.0);
    let mut rig = Rig::new(vec![target, both], true);
    rig.s.settle_media();
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let at = start(&mut rig.s, 2);
    rig.s.run(BLOCK);
    let params: Vec<_> = rig.picture().ramps.into_keys().collect();
    assert_eq!(params, vec![(fx(1), "saturation".to_owned())]);
    let before = rig.sent().len();
    let (list, value) = (Medium::Sound, effects(json!([])));
    rig.edit(1, CueProperty::Effects { list, value });
    let after: Vec<_> = rig.sent().split_off(before);
    assert!(
        !after
            .iter()
            .any(|m| matches!(m, ToStage::EffectRamp { .. } | ToStage::Geometry { .. })),
        "{after:?}"
    );
    near(rig.picture().saturation(1, at + 4000), 0.5);
}

/// A Video cue's sound and picture each have an effect, of one id, and one Fade moves a value of
/// both: the sound is heard to fall while the picture's value goes to the stage host. An edit of
/// either then reaches its own alone.
#[test]
fn one_fade_moves_the_effects_of_a_video_cues_sound_and_picture() {
    let quieter = |db: f64| json!([trim(1, db)]);
    let mut both = fade(2, 0.0, 0.1);
    let CueKind::Fade { effects: own, .. } = &mut both.kind else {
        panic!("another kind")
    };
    **own = effects(quieter(-24.0));
    let target = video_cue(1, &movie(), quieter(0.0));
    let mut rig = Rig::new(vec![target, both], true);
    rig.s.settle_media();
    let t0 = start(&mut rig.s, 1) as usize;
    rig.s.run(1000);
    let at = start(&mut rig.s, 2);
    rig.s.run(1400);
    let loud = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let one = rig.s.channel(0);
    let from = at as usize;
    let (before, after) = (
        loud(&one[t0 + 500..from]),
        loud(&one[from + 1000..from + 1300]),
    );
    assert!(before > 0.3, "{before}");
    assert!(after > 0.01 && after < before / 10.0, "{before} {after}");
    near(rig.picture().saturation(1, at + 400), 0.5);
    near(rig.picture().saturation(1, at + 800), 0.0);

    let sent = rig.sent().len();
    let (list, value) = (Medium::Picture, effects(json!([colour(1, 0.3, 0.0)])));
    rig.edit(1, CueProperty::Effects { list, value });
    rig.s.run(400);
    assert!(rig.sent().len() > sent, "the picture has the edit");
    let end = rig.s.now() as usize;
    let still = loud(&rig.s.channel(0)[end - 200..]);
    assert!(
        still > 0.01 && still < before / 10.0,
        "the sound's effect stays where it was: {still}"
    );
}

/// What the stage host says of effects it cannot draw reaches the operator once a run, naming the
/// cue; the cues play on, and it changing its mind over and over says no more.
#[test]
fn effects_the_stage_host_leaves_out_are_told_once() {
    let some = || look(BlendMode::Normal, json!([invert(1, true)]));
    let cues = vec![
        text_cue(1, some()),
        text_cue(2, some()),
        text_cue(3, PictureLook::default()),
    ];
    let mut rig = Rig::new(cues, true);
    for n in 1..=3 {
        start(&mut rig.s, n);
        rig.s.run(BLOCK);
    }
    let first = (rig.sent().iter())
        .find_map(|m| match m {
            ToStage::Play { picture, .. } => Some(*picture),
            _ => None,
        })
        .unwrap();
    assert_eq!(rig.told(), vec![]);
    let no_memory = "no memory for a blend texture";
    rig.say(&status(
        Some(first),
        EffectsState::Unavailable,
        Some(no_memory),
    ));
    let told = rig.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        (told[0].0.as_str(), told[0].2),
        ("video_effects_failed", Some(1))
    );
    assert!(told[0].1.contains(no_memory));
    // The stage host may still draw its effects: the words must not say that they are gone.
    assert!(told[0].1.contains("not all drawn"), "{}", told[0].1);

    let unavailable = status(None, EffectsState::Unavailable, Some("no shader"));
    let flap = unavailable.clone() + &status(None, EffectsState::Drawn, None);
    // A second of its own for what follows, and it lasts until the clock is moved again.
    rig.clock.advance(&mut rig.s, 1);
    rig.say(&(flap.repeat(100) + &unavailable));
    let messages = rig.s.take_outbound();
    let lines = messages
        .iter()
        .filter(|m| {
            matches!(m, ServerMessage::Log { level, message, .. }
            if *level != LogLevel::Error && message.contains("video effects"))
        })
        .count();
    // All of it is one second's: what that second has room for.
    assert_eq!(lines, 20, "log lines");
    // The tick that read it has told it already, or the next one does.
    let mut told: Vec<_> = (warnings(&messages).into_iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, cue, .. } if code.starts_with("video_effects") => {
                Some((code, cue.map(|c| c.0.as_u128())))
            }
            _ => None,
        })
        .collect();
    told.extend(rig.told().into_iter().map(|(code, _, cue)| (code, cue)));
    told.sort_by_key(|t| t.1);
    let code = "video_effects_unavailable".to_owned();
    assert_eq!(told, vec![(code.clone(), Some(1)), (code, Some(2))]);
    rig.say(&flap.repeat(100));
    assert_eq!(rig.told(), vec![]);
    // Once the second is over, one line says how many it dropped, with no report to bring it out.
    let not_logged = |rig: &mut Rig| -> Vec<String> {
        rig.s.run(2 * BLOCK);
        (rig.s.control().show_log().tail(1000).iter())
            .filter(|e| e.message.contains("video output reports were not logged"))
            .map(|e| e.message.clone())
            .collect()
    };
    assert_eq!(not_logged(&mut rig), Vec::<String>::new());
    rig.clock.advance(&mut rig.s, 1);
    let said = not_logged(&mut rig);
    assert_eq!(said.len(), 1, "{said:?}");
    let dropped = said[0].split(' ').next().unwrap().parse::<u32>().unwrap();
    // Both bursts, less the 20 lines there was room for; what else the stage host said counts too.
    assert!(dropped >= 201 + 200 - 20, "{said:?}");
    assert!((1..=3).all(|n| rig.state(n) == CueState::Running));
}

/// The graphics card cannot keep up: each cue the stage host leaves effects out of is told once a
/// run, in the show log too, beside whatever else was told of it. It plays on, its Fade moves and
/// a GO and a stop go out as ever, and a stage host started since is told to leave them out from
/// the first frame. The cue's next run has them again.
#[test]
fn an_overload_is_told_once_for_each_cue_and_lasts_its_run() {
    let some = || look(BlendMode::Normal, json!([colour(1, 1.0, 0.0)]));
    let mut cues: Vec<Cue> = (1..=3).map(|n| text_cue(n, some())).collect();
    cues.push(fade(4, 0.0, 1.0));
    let mut rig = Rig::new(cues, true);
    for n in 1..=2 {
        start(&mut rig.s, n);
        rig.s.run(BLOCK);
    }
    let plays = |rig: &mut Rig| -> Vec<u64> {
        let sent = rig.sent();
        (sent.iter())
            .filter_map(|m| match m {
                ToStage::Play { picture, .. } => Some(*picture),
                _ => None,
            })
            .collect()
    };
    // Whether the stage host that is up was told of each picture at its load.
    let sheds = |rig: &mut Rig| -> Vec<bool> {
        let (sent, played) = (rig.sent(), plays(rig));
        let shed = |id: &u64| {
            (sent.iter()).find_map(|m| match m {
                ToStage::Load { picture, shed, .. } if picture == id => Some(*shed),
                _ => None,
            })
        };
        played.iter().filter_map(shed).collect()
    };
    let [first, second] = plays(&mut rig)[..] else {
        panic!("two pictures")
    };
    let overloaded = |p| status(Some(p), EffectsState::Overloaded, None);
    rig.s.take_outbound();
    // With another reason at once: neither hides the other.
    let failed = status(Some(first), EffectsState::Unavailable, Some("no memory"));
    rig.say(&(overloaded(first) + &failed + &overloaded(first)));
    let messages = rig.s.take_outbound();
    let mut codes: Vec<_> = (warnings(&messages).into_iter())
        .filter_map(|w| match w {
            WireWarning::Notice { code, cue, .. } if code.starts_with("video_effects") => {
                Some((code, cue.map(|c| c.0.as_u128())))
            }
            _ => None,
        })
        .collect();
    codes.extend(rig.told().into_iter().map(|t| (t.0, t.2)));
    codes.sort();
    let of = |code: &str, cue| (format!("video_effects_{code}"), Some(cue));
    assert_eq!(codes, vec![of("failed", 1), of("overloaded", 1)]);
    rig.say(&(overloaded(first) + &overloaded(second)));
    let told = rig.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!((told[0].0.clone(), told[0].2), of("overloaded", 2));
    let logged = (rig.s.control().show_log().tail(200).iter())
        .filter(|e| e.message.contains("the graphics card cannot keep up"))
        .count();
    assert_eq!(logged, 2, "a line in the show log for each cue");

    // Its Fade and the next GO go out at once.
    start(&mut rig.s, 4);
    start(&mut rig.s, 3);
    rig.s.run(BLOCK);
    let sent = rig.sent();
    assert!(
        (sent.iter())
            .any(|m| matches!(m, ToStage::EffectRamp { picture, .. } if *picture == first))
    );
    assert_eq!(plays(&mut rig).len(), 3);
    let (fading, running) = (CueState::Fading, CueState::Running);
    assert_eq!([1, 2, 3].map(|n| rig.state(n)), [fading, running, running]);

    rig.crash();
    rig.say("");
    assert!(asked(&mut rig));
    assert_eq!(sheds(&mut rig), [true, true, false]);
    assert_eq!(rig.told(), vec![], "told already");

    rig.s.transport(TransportAction::HardStop { cue: id(1) });
    rig.s.run(BLOCK);
    assert!(
        (rig.sent().iter())
            .any(|m| matches!(m, ToStage::Stop { picture, .. } if *picture == first))
    );
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    assert_eq!(sheds(&mut rig), [true, true, false, false], "its next run");
}

/// A second crash within a minute with effects in use, or one while they are being built: the
/// next stage host is started without them, the operator told, the picture there, and no cue
/// broken for it. A crash an hour after another is no second one.
#[test]
fn crashes_over_effects_start_the_stage_host_without_them() {
    let cues = || {
        let list = json!([invert(1, true)]);
        vec![text_cue(1, look(BlendMode::Add, list))]
    };
    let check_off = |mut rig: Rig| {
        assert!(!asked(&mut rig));
        assert!(rig.picture().look.is_plain());
        let told = rig.told();
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            (told[0].0.as_str(), told[0].2),
            ("video_effects_off", Some(1))
        );
        // The stage host's own word is not asked for: it is given nothing to draw.
        rig.crash();
        assert!(!asked(&mut rig), "they stay off");
        assert_eq!(rig.state(1), CueState::Running);
    };

    let mut rig = Rig::new(cues(), true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    rig.crash();
    assert!(asked(&mut rig));
    // The stand-in has said it built them once the next line it writes is read.
    rig.say("");
    rig.clock.advance(&mut rig.s, 3600);
    rig.crash();
    assert!(asked(&mut rig));
    rig.say("");
    rig.s.take_outbound();
    rig.crash();
    check_off(rig);

    let mut rig = Rig::saying(cues(), true, "");
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    rig.crash();
    check_off(rig);
}

/// A Fade fired while its target's start still waits for its file's probe: the picture is loaded
/// where the Fade has its effect by then, still moving.
#[test]
fn a_picture_loaded_late_starts_where_a_fade_has_its_effects() {
    let path = file("png", b"a still");
    gate(&path);
    let mut rig = Rig::new(vec![text_cue(3, PictureLook::default())], true);
    for (index, cue) in [video_cue(1, &path, json!([])), fade(2, 0.0, 2.0)]
        .into_iter()
        .enumerate()
    {
        let at = openlab_core::Position {
            list: list_id(),
            parent: None,
            index,
        };
        rig.command(Command::AddCue {
            at,
            cue,
            auto_number: false,
        });
    }
    start(&mut rig.s, 1);
    let at = start(&mut rig.s, 2);
    rig.s.run_unsettled(4000);
    release(&path);
    rig.s.settle_media();
    rig.s.run(4000);
    let p = rig.picture();
    let now = rig.s.now();
    near(p.saturation(1, now), 1.0 - (now - at) as f64 / 16000.0);
    near(p.saturation(1, at + 16000), 0.0);
}

/// A seek of a movie mid-Fade leaves its picture's effect where the Fade has it.
#[test]
fn a_seek_leaves_an_effect_where_the_fade_has_it() {
    let mut rig = Rig::new(
        vec![video_cue(1, &movie(), json!([])), fade(2, 0.0, 2.0)],
        true,
    );
    rig.s.settle_media();
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    let at = start(&mut rig.s, 2);
    rig.s.run_until(at + 3200);
    let seek = TransportAction::Seek {
        cue: id(1),
        position: 0.1,
    };
    rig.s.transport(seek);
    rig.s.run(1600);
    let p = rig.picture();
    for t in (at..rig.s.now()).step_by(200) {
        near(p.saturation(1, t), 1.0 - (t - at) as f64 / 16000.0);
    }
}

/// A Video cue whose sound moves to another device mid-Fade: its picture plays on, its effect
/// where the Fade has it.
#[test]
fn a_device_move_leaves_an_effect_where_the_fade_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let (gate, clock) = (WriterGate::default(), HandClock::new());
    let cues = vec![video_cue(1, &movie(), json!([])), fade(2, 0.0, 2.0)];
    let (ws, mine) = staged(cues, dir.path(), true, "", &gate, &clock);
    let mut s = two_device_show_of(ws, |c| {
        c.clock = mine.clock;
        c.stage_host = mine.stage_host;
        c.picture_probe = mine.picture_probe;
    });
    s.wait_until(|c| c.stage_host_pid().is_some());
    let mut start = |n| {
        let at = s.now();
        s.transport(TransportAction::Start {
            cue: id(n),
            audition: false,
        });
        s.run(4 * BLOCK);
        at
    };
    start(1);
    let at = start(2);
    s.run(1000);
    map_patch(&mut s, patch_id(), DEV2_NAME);
    s.run(3000);
    assert!(
        s.device_channel(DEV2, 0).iter().any(|x| x.abs() > 0.01),
        "its sound moved"
    );
    let now = s.now();
    let picture = 1 << 52;
    s.control().send_stage_picture(ToStage::Unload { picture });
    s.wait_until(|_| {
        gate.written()
            .iter()
            .any(|l| l.contains(&picture.to_string()))
    });
    let sent = since_hello(&gate);
    let plays = |m: &&ToStage| matches!(m, ToStage::Load { .. });
    assert_eq!(sent.iter().filter(plays).count(), 1, "played on untouched");
    let p = Picture::last_played(&sent);
    for t in (at..now).step_by(200) {
        near(p.saturation(1, t), 1.0 - (t - at) as f64 / 16000.0);
    }
}

/// In a show without effects a movie that crashes the stage host is found as ever, at its second
/// crash, though the stage host never said that it had built what draws effects: they stay on.
#[test]
fn a_crashing_movie_in_a_show_without_effects_breaks_at_its_second_crash() {
    let mut plain = video_cue(1, &movie(), json!([]));
    let CueKind::Video { picture, .. } = &mut plain.kind else {
        panic!("another kind")
    };
    **picture = PictureLook::default();
    let mut rig = Rig::saying(vec![plain], true, "");
    rig.s.settle_media();
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    for state in [CueState::Running, CueState::Broken] {
        rig.crash();
        rig.s.run(BLOCK);
        assert_eq!(rig.state(1), state);
        assert!(asked(&mut rig));
    }
}

/// A cue with effects that is only opened ahead shows none: two crashes leave them on.
#[test]
fn effects_opened_ahead_and_not_shown_are_not_in_use_at_a_crash() {
    let ahead = text_cue(1, look(BlendMode::Add, json!([])));
    let mut rig = Rig::new(vec![ahead, text_cue(2, PictureLook::default())], true);
    start(&mut rig.s, 2);
    for _ in 0..3 {
        assert!(rig.s.wait_for(|c| c.pictures_primed() == (1, 1)));
        // What it says is read by now, that it built them too.
        rig.say("");
        rig.crash();
        assert!(asked(&mut rig));
    }
}

/// A stage host that hangs twice within a minute with effects shown is started without them.
#[test]
fn hangs_with_effects_shown_turn_them_off_too() {
    let mut rig = Rig::new(vec![text_cue(1, look(BlendMode::Add, json!([])))], true);
    std::fs::write(rig.dir.path().join("hangs"), "").unwrap();
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    for on in [true, false] {
        rig.clock.hang_until_killed(&mut rig.s, 5);
        rig.up();
        assert_eq!(asked(&mut rig), on);
        rig.s.run(BLOCK);
    }
    assert_eq!(rig.state(1), CueState::Running);
}

/// Effects count as in use only while a picture has them: once that is gone and only plain ones
/// are up, no crash or hang turns effects off. While it fades out they are in use still.
#[test]
fn crashes_and_hangs_under_plain_pictures_never_turn_effects_off() {
    let cues = || {
        let seen = look(BlendMode::Add, json!([invert(1, true)]));
        vec![text_cue(1, seen), text_cue(2, PictureLook::default())]
    };
    // How the effects' cue ends, whether the clock then passes its end, and by a hang or a crash.
    for (fades, ended, hangs) in [
        (false, true, false),
        (false, true, true),
        (true, true, false),
        (true, false, false),
    ] {
        let what = format!("fades {fades}, ended {ended}, hangs {hangs}");
        let mut rig = Rig::new(cues(), true);
        if hangs {
            std::fs::write(rig.dir.path().join("hangs"), "").unwrap();
        }
        start(&mut rig.s, 2);
        for round in 0..2 {
            start(&mut rig.s, 1);
            rig.s.run(BLOCK);
            rig.say("");
            assert!(rig.shows_seen(), "{what}, round {round}");
            rig.s.transport(if fades {
                TransportAction::PANIC
            } else {
                TransportAction::HardStop { cue: id(1) }
            });
            rig.s.run(BLOCK);
            rig.say("");
            if ended {
                // Past its fade, and past a ping it answers.
                rig.pass();
            }
            if hangs {
                rig.clock.hang_until_killed(&mut rig.s, 5);
                rig.up();
            } else {
                rig.crash();
            }
            assert_eq!(
                asked(&mut rig),
                ended || round == 0,
                "{what}, round {round}"
            );
            rig.say("");
            rig.s.run(20 * 8000);
            start(&mut rig.s, 2);
        }
    }
}

/// A stage host that sends more than it may is stopped, and that is no hang of what it draws.
#[test]
fn a_stage_host_that_floods_does_not_turn_effects_off() {
    let mut rig = Rig::new(vec![text_cue(1, look(BlendMode::Add, json!([])))], true);
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    for _ in 0..3 {
        rig.say("");
        let pid = rig.hellos();
        let flood = line(&FromStage::Pong { seq: u64::MAX }).repeat(3000);
        next_words(rig.dir.path(), flood);
        let (stage, frame) = (stage_id(), 1);
        rig.s
            .control()
            .send_stage_picture(ToStage::TestCard { stage, frame });
        let gate = rig.gate.clone();
        assert!(rig.s.wait_for(|_| hellos(&gate) > pid), "stopped");
        rig.up();
        assert!(asked(&mut rig));
        assert!(rig.picture().look.is_seen());
    }
}

/// A graphics driver that crashes building what draws effects takes the video of a show without
/// any with it, until the third stage host in a row has gone so: the next builds nothing.
#[test]
fn a_build_that_keeps_crashing_is_given_up_in_a_show_without_effects() {
    let mut rig = Rig::saying(vec![text_cue(1, PictureLook::default())], true, "");
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    for on in [true, true, false, false] {
        rig.crash();
        assert_eq!(asked(&mut rig), on);
    }
    assert_eq!(rig.state(1), CueState::Running);
    assert_eq!(rig.told(), vec![], "it misses nothing");
}

/// A picture fading out as its stage host crashes is given to the next with its stop: it is shown
/// there until that fade ends, and a crash meanwhile counts.
#[test]
fn a_picture_that_fades_out_across_a_crash_is_shown_until_its_fade_ends() {
    let seen = look(BlendMode::Add, json!([invert(1, true)]));
    let mut rig = Rig::new(vec![text_cue(1, seen)], true);
    rig.command(Command::SetWorkspaceSetting {
        setting: openlab_core::WorkspaceSetting::PanicDuration { value: 10.0 },
    });
    start(&mut rig.s, 1);
    rig.s.run(BLOCK);
    rig.say("");
    rig.s.transport(TransportAction::PANIC);
    rig.s.run(BLOCK);
    rig.crash();
    assert!(asked(&mut rig));
    rig.say("");
    rig.clock.advance(&mut rig.s, 1);
    rig.crash();
    assert!(!asked(&mut rig), "the second crash with effects shown");
}

impl Rig {
    /// The pictures played on the stage host that is up, bottom first as it lays those of one
    /// layer: by the place its plays give each. Each named by its text's first line or its file's
    /// name.
    fn stacked(&mut self) -> Vec<String> {
        let sent = self.sent();
        let mut played: Vec<((u64, u64), u64)> = (sent.iter())
            .filter_map(|m| match m {
                ToStage::Play { picture, place, .. } => Some((*place, *picture)),
                _ => None,
            })
            .collect();
        played.sort_unstable();
        played.dedup();
        let name = |id: u64| {
            (sent.iter()).find_map(|m| match m {
                ToStage::Load {
                    picture,
                    text: Some(text),
                    ..
                } if *picture == id => Some(text.text.clone()),
                ToStage::Load { picture, file, .. } if *picture == id => {
                    let name = Path::new(file).file_name()?;
                    Some(name.to_str()?.to_owned())
                }
                _ => None,
            })
        };
        (played.into_iter())
            .map(|(_, p)| name(p).unwrap())
            .collect()
    }
}

/// Pictures started on one sample lie in the order their starts were given, a group's in list
/// order, the last on top: also when the first was opened later than the others (edited while it
/// stood by, its file read last), and on a stage host started after.
#[test]
fn pictures_started_on_one_sample_lie_in_list_order() {
    let plain = PictureLook::default;
    let group = |children| {
        let mode = openlab_core::GroupMode::Timeline;
        cue(
            10,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        )
    };
    for how in ["standing by", "edited standing by", "read last"] {
        let late = file("png", b"a still");
        let late_name = late.file_name().unwrap().to_str().unwrap().to_owned();
        let mut rig = if how == "read last" {
            gate(&late);
            let mut rig = Rig::new(vec![group(Vec::new())], true);
            let cues = [video_cue(11, &late, json!([])), text_cue(12, plain())];
            for (index, cue) in cues.into_iter().enumerate() {
                let at = openlab_core::Position {
                    list: list_id(),
                    parent: Some(id(10)),
                    index,
                };
                rig.command(Command::AddCue {
                    at,
                    cue,
                    auto_number: false,
                });
            }
            rig
        } else {
            let mut rig = Rig::new(
                vec![group(vec![text_cue(11, plain()), text_cue(12, plain())])],
                true,
            );
            assert!(rig.s.wait_for(|c| c.pictures_primed() == (2, 2)), "{how}");
            rig
        };
        if how == "edited standing by" {
            let mut kind = text_cue(11, plain()).kind;
            if let CueKind::Text { style, .. } = &mut kind {
                style.text = "cue 11 edited".into();
            }
            rig.edit(11, CueProperty::Kind { value: kind });
            assert!(rig.s.wait_for(|c| c.pictures_primed() == (2, 2)), "{how}");
        }
        start(&mut rig.s, 10);
        if how == "read last" {
            release(&late);
            rig.s.settle_media();
        }
        rig.s.run(BLOCK);
        let first = match how {
            "standing by" => "cue 11",
            "edited standing by" => "cue 11 edited",
            _ => &late_name,
        };
        assert_eq!(rig.stacked(), [first, "cue 12"], "{how}");
        rig.crash();
        assert_eq!(rig.stacked(), [first, "cue 12"], "{how}, started again");
    }
}

/// A movie whose slices are edited as it plays takes the new plan with its sound, in a voice of
/// its own: a Hard Stop All, or a pause, resume and double Panic, on each block around that
/// voice's start leaves nothing sounding.
#[test]
fn a_stop_as_a_movies_sound_changes_voice_silences_it() {
    for paused in [false, true] {
        for blocks in 0..16 {
            let mut rig = Rig::new(vec![video_cue(1, &movie(), json!([]))], true);
            start(&mut rig.s, 1);
            rig.s.run(1280);
            let fields = json!({ "slices": [{ "time": 0.4, "play_count": 0 }] });
            let value = fields.as_object().cloned().unwrap();
            rig.edit(1, CueProperty::KindFields { value });
            rig.s.run(blocks * BLOCK);
            if paused {
                rig.s.transport(TransportAction::PauseAll);
                rig.s.run(5 * BLOCK);
                rig.s.transport(TransportAction::ResumeAll);
                rig.s.run(5 * BLOCK);
                rig.s.transport(TransportAction::PANIC);
                rig.s.transport(TransportAction::PANIC);
            } else {
                rig.s.transport(TransportAction::HardStopAll);
            }
            let from = (rig.s.now() + BLOCK) as usize;
            assert!(first_nonzero(&rig.s.channel(0)).is_some(), "it plays");
            rig.s.run(2400);
            let on = last_nonzero(&rig.s.channel(0)[from..]);
            assert_eq!(on, None, "{blocks} blocks after, paused {paused}");
        }
    }
}

/// Two movies started together, the second a part of a block after the first, as soon as a slow
/// file is read, and paused in that very block: the second's sound is held on its start, still
/// ahead, and the first's with it, so both pictures stand there too, and pictures and sounds go on
/// together, after a while or in the same block.
#[test]
fn a_pause_in_a_movies_first_block_holds_picture_and_sound_on_one_sample() {
    let ahead = 40;
    let rig = || {
        let mut first = video_cue(1, &movie(), json!([]));
        first.continue_mode = ContinueMode::AutoContinue;
        first.post_wait = secs(ahead);
        let mut rig = Rig::new(vec![first], true);
        rig.s.wait_for_pictures(false);
        let slow = movie();
        gate(&slow);
        let mut cue = video_cue(2, &slow, json!([]));
        cue.kind.levels_mut().unwrap().crosspoints[0].output = 1;
        let at = openlab_core::Position {
            list: list_id(),
            parent: None,
            index: 1,
        };
        rig.command(Command::AddCue {
            at,
            cue,
            auto_number: false,
        });
        start(&mut rig.s, 1);
        rig.s.run(5 * BLOCK);
        release(&slow);
        rig.s.settle_media();
        // Read, opened and dated, with no block played since.
        assert!(rig.s.wait_for(|c| c.pictures_waiting() == 0));
        rig
    };
    let mut unpaused = rig();
    let began = unpaused.s.now();
    unpaused.s.run(20 * BLOCK);
    let unpaused = unpaused.s.channel(0);
    for blocks in [5, 0] {
        let mut rig = rig();
        assert_eq!(rig.s.now(), began);
        rig.s.transport(TransportAction::PauseAll);
        rig.s.run(blocks * BLOCK);
        rig.s.transport(TransportAction::ResumeAll);
        rig.s.run(20 * BLOCK);
        let told = rig.plays_and_pauses();
        let held = began + ahead;
        let on = held.max(began + blocks * BLOCK);
        let first = vec![(began, 0), (held, ahead), (on, ahead)];
        let second = vec![(held, 0), (held, 0), (on, 0)];
        assert_eq!(told, [first, second], "{blocks} blocks");
        // The sound goes on from where the picture does, the pause's fades over.
        let heard = rig.s.channel(0);
        let (from, was) = ((on + 200) as usize, (held + 200) as usize);
        assert_eq!(heard[from..from + 400], unpaused[was..was + 400]);
    }
}

/// What the operator does, in the sweep below.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    Seek,
    Pause,
    Resume,
    Block,
}

/// Every order of up to `most` things done, each of them doing something: no pause of a paused
/// show, no resume of a playing one.
fn orders(most: usize) -> Vec<Vec<Did>> {
    let mut all = vec![vec![]];
    let mut from = 0;
    for _ in 0..most {
        let to = all.len();
        for i in from..to {
            let paused = (all[i].iter().rev())
                .find(|d| matches!(d, Did::Pause | Did::Resume))
                .is_some_and(|d| *d == Did::Pause);
            let turn = if paused { Did::Resume } else { Did::Pause };
            for did in [Did::Seek, turn, Did::Block] {
                let next = [&all[i][..], &[did]].concat();
                all.push(next);
            }
        }
        from = to;
    }
    all
}

/// Starts both movies, does as `order` says and lets them play on: the frames their pictures are on
/// and those their sounds are, if they differ.
fn drift(s: &mut OfflineShow, gate: &WriterGate, order: &[Did]) -> Option<String> {
    let told = gate.written().len();
    gate.pause();
    start(s, 1);
    s.run(BLOCK);
    gate.resume();
    assert!(s.wait_for(|c| c.pictures_waiting() == 0));
    for did in order {
        match did {
            // Of the second alone: the first is held or goes on beside it.
            Did::Seek => {
                s.transport(TransportAction::Seek {
                    cue: id(2),
                    position: 0.25,
                });
            }
            Did::Pause => {
                s.transport(TransportAction::PauseAll);
            }
            Did::Resume => {
                s.transport(TransportAction::ResumeAll);
            }
            Did::Block => s.run(BLOCK),
        }
    }
    s.transport(TransportAction::ResumeAll);
    let (shown, heard) = shown_and_heard(s, gate, told);
    (shown != heard).then(|| format!("{order:?}: {shown:?}, {heard:?}"))
}

/// Lets the two movies play on and stops them: the frames their pictures are on at the last sample, by
/// what the stage host was told since `told`, and those their sounds are.
fn shown_and_heard(s: &mut OfflineShow, gate: &WriterGate, told: usize) -> (Vec<i64>, Vec<i64>) {
    // Past the crossfade of the last seek, which waits for that of the one before.
    s.run(30 * BLOCK);
    // The last sample heard, and the frame of each movie its picture is on then.
    let last = s.rendered() - 1;
    s.transport(TransportAction::HardStopAll);
    s.run(BLOCK);
    let mark = (1 << 52) + told as u64;
    (s.control()).send_stage_picture(ToStage::Unload { picture: mark });
    let mark = encode(&ToStage::Unload { picture: mark }).unwrap();
    assert!(s.wait_for(|_| gate.written().iter().rev().any(|l| l == mark.trim_end())));
    let mut plays: BTreeMap<u64, i64> = BTreeMap::new();
    for line in &gate.written()[told..] {
        let line = openlab_core::stage_link::decode_to_stage(line.as_bytes());
        if let ToStage::Play {
            picture, at, into, ..
        } = line.unwrap()
        {
            let into = (into * f64::from(RATE)).round() as i64;
            plays.insert(picture, into + last as i64 - at as i64);
        }
    }
    let shown: Vec<i64> = plays.into_values().collect();
    let heard: Vec<i64> = (0..2)
        .map(|out| (s.audio()[last as usize * 2 + out] * 32768.0).round() as i64 - 1)
        .collect();
    (shown, heard)
}

/// Two movies started together, the second a part of a block after the first, both as soon as a
/// slow stage host has opened them; then every order of seeks, pauses, resumes and blocks. Once all
/// play again, each picture is on the very frame its sound is.
#[test]
fn a_movies_picture_is_where_its_sound_is_after_any_seeks_pauses_and_resumes() {
    let path = file(
        "m4a",
        include_bytes!("../../../audio/tests/fixtures/ramp.m4a"),
    );
    let mut first = video_cue(1, &path, json!([]));
    first.continue_mode = ContinueMode::AutoContinue;
    first.post_wait = secs(40);
    let mut second = video_cue(2, &path, json!([]));
    second.kind.levels_mut().unwrap().crosspoints[0].output = 1;
    let cues = vec![first, second];

    let mut apart = Vec::new();
    let orders = orders(5);
    // A new show now and then: all that is told to a stage host is read again after each order.
    for batch in orders.chunks(12) {
        let dir = tempfile::tempdir().unwrap();
        let (gate, clock) = (WriterGate::default(), HandClock::new());
        let built = status(None, EffectsState::Drawn, None);
        let (ws, mut c) = staged(cues.clone(), dir.path(), true, &built, &gate, &clock);
        // Nothing stands by open, so each start waits for the stage host.
        c.prime_cues = 0;
        let mut s = show_with(ws, c);
        assert!(s.wait_for(|c| c.stage_host_pid().is_some()));
        s.wait_for_pictures(false);
        apart.extend(batch.iter().filter_map(|order| drift(&mut s, &gate, order)));
    }
    let (n, of) = (apart.len(), orders.len());
    apart.truncate(12);
    assert!(
        n == 0,
        "{n} of {of} apart (order, shown, heard): {apart:#?}"
    );
}

/// The preview of a playlist with two Text cues shows both on their stage at once, starts neither in
/// the show, and takes both off as it is stopped.
#[test]
fn a_playlists_preview_shows_its_text_cues_on_their_stage() {
    let kind = CueKind::Group {
        crossfade: Default::default(),
        mode: openlab_core::GroupMode::Playlist {
            loop_: false,
            shuffle: false,
        },
        children: [1, 2]
            .map(|n| text_cue(n, look(BlendMode::Normal, json!([]))))
            .to_vec(),
    };
    let mut rig = Rig::new(vec![cue(10, kind)], true);
    rig.s.transport(TransportAction::Preview {
        cue: id(10),
        audition: false,
    });
    rig.s.run(RATE.into());
    let played = rig.plays_and_pauses();
    assert_eq!(played.len(), 2, "{played:?}");
    assert_eq!(played[0], played[1], "on one sample");
    assert_eq!(
        (rig.state(1), rig.state(2)),
        (CueState::Idle, CueState::Idle)
    );
    rig.s
        .transport(TransportAction::StopPreview { cue: Some(id(10)) });
    rig.s.run(RATE.into());
    assert_eq!(rig.s.control().pictures_live(), 0);
}

/// A cue that pauses or resumes two movies at the end of a moment that takes many blocks to work out:
/// it is carried out late, on one sample, and each picture goes on on the frame its sound does.
#[test]
fn a_movie_paused_and_resumed_late_goes_on_with_its_sound() {
    use ContinueMode::AutoContinue as AC;
    let path = file(
        "m4a",
        include_bytes!("../../../audio/tests/fixtures/ramp.m4a"),
    );
    let first = video_cue(1, &path, json!([]));
    let mut second = first.clone();
    second.id = id(2);
    second.kind.levels_mut().unwrap().crosspoints[0].output = 1;
    let group = |n, children| {
        let mode = GroupMode::Timeline;
        cue(
            n,
            CueKind::Group {
                crossfade: Default::default(),
                mode,
                children,
            },
        )
    };
    let waits = (0..5_000).map(|n| cue(10_000 + n, CueKind::Wait { duration: 600.0 }));
    // Each moment: a crowd of cues is paused and resumed again and again, then the act on the movies.
    let act = |n: u128, kind: CueKind| {
        let crowd = Some(id(900));
        let mut acts = Vec::new();
        for i in 0..6 {
            acts.push(cue(n + 2 * i, CueKind::Pause { target: crowd }));
            acts.push(cue(n + 2 * i + 1, CueKind::Start { target: crowd }));
        }
        acts.iter_mut().for_each(|c| c.continue_mode = AC);
        acts.push(cue(n + 50, kind));
        acts
    };
    let target = Some(id(3));
    let mut cues = vec![group(3, vec![first, second]), group(900, waits.collect())];
    cues.extend(act(100, CueKind::Pause { target }));
    cues.extend(act(200, CueKind::Start { target }));

    for late in [(true, false), (false, true), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let (gate, clock) = (WriterGate::default(), HandClock::new());
        let built = status(None, EffectsState::Drawn, None);
        let (ws, c) = staged(cues.clone(), dir.path(), true, &built, &gate, &clock);
        let mut s = show_with(ws, c);
        assert!(s.wait_for(|c| c.stage_host_pid().is_some()));
        s.wait_for_pictures(false);
        start(&mut s, 900);
        s.run(BLOCK);
        let told = gate.written().len();
        start(&mut s, 3);
        s.run(4 * BLOCK);
        for (late, alone, cue) in [(late.0, 150, 100), (late.1, 250, 200)] {
            start(&mut s, if late { cue } else { alone });
            assert_eq!(s.control().is_behind(), late);
            while s.control().is_behind() {
                s.render_only(BLOCK);
                s.control_mut().tick();
            }
            s.run(4 * BLOCK);
        }
        let (shown, heard) = shown_and_heard(&mut s, &gate, told);
        assert_eq!(shown, heard, "(pause, resume) late: {late:?}");
    }
}

/// A second of a movie, played `last` times, whose sound names its frames, half a second into
/// playing at `rate`, its pitch kept or not; its file can be gated.
fn rated_movie(rate: f64, keep: bool, last: PlayCount) -> (Rig, PathBuf) {
    let (mut rig, path) = movie_beside(rate, keep, last, Vec::new());
    start(&mut rig.s, 1);
    rig.s.run(u64::from(RATE) / 2);
    (rig, path)
}

/// That movie at rest, as cue 1, with cues of `others` after it.
fn movie_beside(rate: f64, keep: bool, last: PlayCount, others: Vec<Cue>) -> (Rig, PathBuf) {
    let ramp = include_bytes!("../../../audio/tests/fixtures/ramp.m4a");
    let path = file("m4a", ramp);
    let mut movie = video_cue(1, &path, json!([]));
    let CueKind::Video { timing, .. } = &mut movie.kind else {
        panic!("another kind")
    };
    (timing.rate, timing.preserve_pitch) = (rate, keep);
    timing.last_slice_play_count = last;
    let dir = tempfile::tempdir().unwrap();
    let (gate, clock) = (WriterGate::default(), HandClock::new());
    let built = status(None, EffectsState::Drawn, None);
    let cues = std::iter::once(movie).chain(others).collect();
    let (ws, mut c) = staged(cues, dir.path(), true, &built, &gate, &clock);
    c.streamer.before_open = gated_open;
    let mut rig = Rig {
        s: show_with(ws, c),
        gate,
        clock,
        dir,
        markers: 0,
    };
    rig.up();
    rig.s.settle_media();
    (rig, path)
}

/// The file frame a sample of that movie names.
fn movie_frame(v: f32) -> f64 {
    f64::from(v) * 32_768.0 - 1.0
}

/// How many of its file's frames that movie's sound plays a sample, lately (the middle of what is
/// measured over 0.3 s, so a pass's end in it does not count).
fn heard_rate(rig: &Rig) -> f64 {
    let ch = rig.s.channel(0);
    let on = |i: usize| (movie_frame(ch[i]) - movie_frame(ch[i - 200])) / 200.0;
    let mut rates: Vec<f64> = (ch.len() - 2400..ch.len()).map(on).collect();
    rates.sort_by(f64::total_cmp);
    rates[rates.len() / 2]
}

/// The movie's sound now plays at `rate` with its pitch not kept (one kept would scramble the
/// frames it names), and its picture was last told the same.
fn moves_at(rig: &mut Rig, rate: f64, why: &str) {
    let heard = heard_rate(rig);
    assert!((heard - rate).abs() < 0.02, "{why}: heard at {heard}");
    let sent = rig.sent();
    let told = (sent.iter().rev()).find_map(|m| match m {
        ToStage::Play { glide, .. } => Some(glide.as_ref().map(|g| g.to)),
        _ => None,
    });
    assert_eq!(told, Some(Some(rate)), "{why}: the picture");
}

/// A playing movie's picture and sound take an edited rate up from any rate, and with the pitch
/// switch in the same edit.
#[test]
fn a_playing_movie_follows_its_rate_from_any_rate_and_with_the_pitch_switch() {
    for (rate, keep, edit) in [
        (1.5, false, json!({ "rate": 2.0 })),
        (1.0, true, json!({ "rate": 2.0, "preserve_pitch": false })),
        (2.0, true, json!({ "preserve_pitch": false })),
    ] {
        let (mut rig, _) = rated_movie(rate, keep, PlayCount::Endless);
        set_fields(&mut rig.s, 1, edit.clone());
        rig.s.run(u64::from(RATE));
        moves_at(&mut rig, 2.0, &format!("{rate}, {edit}"));
    }
}

/// A message of a remote's for a cue; what it is told of a value it asks for.
fn osc(rig: &mut Rig, address: &str, args: &[f64]) -> Option<serde_json::Value> {
    remote(rig.s.control_mut(), address, args)
}

pub(super) fn remote(
    control: &mut Control,
    address: &str,
    args: &[f64],
) -> Option<serde_json::Value> {
    let (reply, mut told) = reply_channel();
    let answer = OscAnswer::default();
    let here = Here {
        address: parse_address(address).unwrap().address,
        args: args.iter().map(|v| rosc::OscType::Double(*v)).collect(),
    };
    control.handle(Inbox::OscHere {
        doc: DocId(0),
        id: RequestId(77),
        here: Box::new(here),
        input: OverrideSwitch::NetworkExternalInput,
        source: "a test".into(),
        answer: answer.clone(),
        reply,
    });
    let done = told.try_recv().unwrap();
    let ok = matches!(
        &done,
        ServerMessage::Result {
            outcome: Outcome::Ok(_),
            ..
        }
    );
    assert!(ok, "{address}: {done:?}");
    answer.get().cloned()
}

/// What picture `id` was told of its geometry's values after it was loaded: each, where it goes, and over
/// how long from when.
fn geometry_ramps(sent: &[ToStage], id: u64) -> Vec<(PictureParam, f64, u64, u64)> {
    (sent.iter())
        .filter_map(|m| match m {
            ToStage::Ramp {
                picture,
                param,
                ramp,
            } if *picture == id => Some((*param, ramp.to, ramp.at, ramp.frames)),
            _ => None,
        })
        .collect()
}

/// The picture played last, and when it was first played.
fn last_play(sent: &[ToStage]) -> (u64, u64) {
    let plays = |m: &ToStage| match m {
        ToStage::Play { picture, at, .. } => Some((*picture, *at)),
        _ => None,
    };
    let (last, _) = sent.iter().rev().find_map(plays).unwrap();
    let mut plays = sent.iter().filter_map(plays);
    plays.find(|(picture, _)| *picture == last).unwrap()
}

/// The picture's part of the flow "live values of a picture": it follows at once, the show keeps what it has,
/// and a start is as saved, or, of a loaded cue, as set live, from its first frame.
#[test]
fn osc_live_picture_leaves_the_show_alone() {
    use PictureParam::{Opacity, ScaleX, TranslationX, TranslationY};
    let (mut rig, _) = rated_movie(1.0, true, PlayCount::Endless);
    let doc = |rig: &Rig| rig.s.control().doc(DocId(0)).unwrap().snapshot();
    let before = doc(&rig);
    assert!(!before.document.dirty);
    osc(&mut rig, "/cue/1/opacity/live", &[0.5]);
    osc(&mut rig, "/cue/1/translation/live", &[10.0, -20.5]);
    osc(&mut rig, "/cue/1/scale/x/live", &[1e9]);
    osc(&mut rig, "/cue/1/translation/x/-/30/live", &[]);
    rig.s.run(u64::from(RATE) / 10);
    let sent = rig.sent();
    let (playing, _) = last_play(&sent);
    let edit = u64::from(RATE) / 100;
    let told: Vec<_> = (geometry_ramps(&sent, playing).into_iter())
        .map(|(param, to, _, frames)| (param, to, frames))
        .collect();
    let widest = PictureParam::ScaleX.clamp(1e9);
    let want = [
        (Opacity, 0.5, edit),
        (TranslationX, 10.0, edit),
        (TranslationY, -20.5, edit),
        (ScaleX, widest, edit),
        (TranslationX, -20.0, edit),
    ];
    assert_eq!(told, want);
    let mut read = |address: &str| osc(&mut rig, address, &[]).unwrap();
    assert_eq!(read("/cue/1/opacity/live"), json!(0.5));
    assert_eq!(read("/cue/1/translation/live"), json!([-20.0, -20.5]));
    assert_eq!(read("/cue/1/scale/live"), json!([widest, 1.0]));
    osc(&mut rig, "/cue/1/opacity/+/0.1/live", &[]);
    osc(&mut rig, "/cue/1/opacity/+/0.1/live", &[]);
    assert_eq!(osc(&mut rig, "/cue/1/opacity/live", &[]), Some(json!(0.7)));
    osc(&mut rig, "/cue/1/opacity/+/5/live", &[]);
    assert_eq!(osc(&mut rig, "/cue/1/opacity/live", &[]), Some(json!(1.0)));
    osc(&mut rig, "/cue/1/opacity/live", &[0.375]);
    let after = doc(&rig);
    assert_eq!(after.workspace, before.workspace);
    assert_eq!(after.revision, before.revision);
    assert!(!after.document.dirty && !after.document.can_undo);

    // Through a pause, and then as saved.
    rig.s.transport(TransportAction::PauseAll);
    rig.s.run(u64::from(RATE) / 10);
    rig.s.transport(TransportAction::ResumeAll);
    rig.s.run(u64::from(RATE) / 10);
    let sent = rig.sent();
    let last = geometry_ramps(&sent, last_play(&sent).0);
    let opacity = last.iter().rev().find(|(param, ..)| *param == Opacity);
    assert_eq!(opacity.map(|o| o.1), Some(0.375));
    rig.s.transport(TransportAction::HardStopAll);
    rig.s.run(u64::from(RATE) / 10);
    start(&mut rig.s, 1);
    rig.s.run(u64::from(RATE) / 10);
    let sent = rig.sent();
    let (again, _) = last_play(&sent);
    assert_ne!(again, playing);
    assert_eq!(geometry_ramps(&sent, again), vec![]);
    let saved = &before.workspace.find_cue(id(1)).unwrap().kind;
    let CueKind::Video {
        geometry: saved, ..
    } = saved
    else {
        panic!("another kind")
    };
    assert!(sent.iter().any(|m| matches!(m,
        ToStage::Load { picture, geometry, .. } if *picture == again && geometry == saved)));

    rig.s.transport(TransportAction::HardStopAll);
    rig.s.transport(TransportAction::Load {
        cue: id(1),
        at: 0.0,
    });
    rig.s.run(u64::from(RATE) / 10);
    osc(&mut rig, "/cue/1/opacity/live", &[0.25]);
    start(&mut rig.s, 1);
    rig.s.run(u64::from(RATE) / 10);
    let sent = rig.sent();
    let (loaded, at) = last_play(&sent);
    assert_eq!(
        geometry_ramps(&sent, loaded),
        vec![(Opacity, 0.25, at, 0)],
        "from its first frame"
    );
}

/// The rate and the pitch switch edited one after the other while the disk is slow to give the
/// first its sound: both are there in the end, in either order, whether the first was only late or
/// given up meanwhile; and a switch put back is as it was.
#[test]
fn a_movies_rate_and_pitch_edited_while_its_sound_is_late_are_both_taken_up() {
    let rate = json!({ "rate": 2.0 });
    let (on, off) = (
        json!({ "preserve_pitch": true }),
        json!({ "preserve_pitch": false }),
    );
    for hold in [1200, 2 * u64::from(RATE)] {
        for (from, keep, edits) in [
            (1.5, true, [&rate, &off]),
            (1.5, true, [&off, &rate]),
            (2.0, false, [&on, &off]),
        ] {
            let (mut rig, path) = rated_movie(from, keep, PlayCount::Endless);
            gate(&path);
            for edit in edits {
                set_fields(&mut rig.s, 1, edit.clone());
                rig.s.run_holding_prepared(2 * BLOCK);
            }
            rig.s.run_holding_prepared(hold);
            release(&path);
            rig.s.run(4 * u64::from(RATE));
            let why = format!("held {hold}, {edits:?}");
            if from == 2.0 {
                let heard = heard_rate(&rig);
                assert!((heard - 2.0).abs() < 0.02, "{why}: heard at {heard}");
            } else {
                moves_at(&mut rig, 2.0, &why);
            }
        }
    }
}

/// A pause or a seek that comes while an edit of the rate waits for its sound, and one of the pitch
/// switch behind it, loses neither.
#[test]
fn a_pause_or_a_seek_keeps_a_movies_rate_and_pitch_edits_that_wait() {
    for seek in [false, true] {
        let (mut rig, path) = rated_movie(1.5, true, PlayCount::Endless);
        gate(&path);
        set_fields(&mut rig.s, 1, json!({ "rate": 2.0 }));
        rig.s.run_holding_prepared(2 * BLOCK);
        set_fields(&mut rig.s, 1, json!({ "preserve_pitch": false }));
        if seek {
            rig.s.transport(TransportAction::Seek {
                cue: id(1),
                position: 0.2,
            });
        } else {
            rig.s.transport(TransportAction::PauseAll);
        }
        rig.s.run_holding_prepared(2 * BLOCK);
        release(&path);
        rig.s.run(u64::from(RATE));
        rig.s.transport(TransportAction::ResumeAll);
        rig.s.run(2 * u64::from(RATE));
        moves_at(&mut rig, 2.0, if seek { "seek" } else { "pause" });
    }
}

/// An end or a slice edited together with the rate, or while the rate waits for its sound, is
/// followed as well, at the new rate.
#[test]
fn an_end_or_a_slice_edited_with_a_movies_rate_is_followed_too() {
    let end = json!({ "end_time": 0.8 });
    let slices = json!({ "slices": [{ "time": 0.6, "play_count": 2 }] });
    for (cut, turn) in [(&end, 0.8), (&slices, 0.6)] {
        for apart in [false, true] {
            let (mut rig, _) = rated_movie(0.5, false, PlayCount::ONCE);
            let mut edit = json!({ "rate": 1.0 });
            if apart {
                set_fields(&mut rig.s, 1, edit.clone());
                rig.s.run_holding_prepared(BLOCK);
                edit = cut.clone();
            } else {
                let cut = cut.as_object().cloned().unwrap();
                edit.as_object_mut().unwrap().extend(cut);
            }
            set_fields(&mut rig.s, 1, edit);
            rig.s.run(u64::from(RATE) / 2);
            let why = format!("{cut}, apart {apart}");
            moves_at(&mut rig, 1.0, &why);
            rig.s.run(u64::from(RATE) / 2);
            let ch = rig.s.channel(0);
            let last = (1..ch.len())
                .find(|&i| movie_frame(ch[i]) < movie_frame(ch[i - 1]) - 1000.0)
                .map(|i| movie_frame(ch[i - 1]) / f64::from(RATE));
            let last = last.expect("never turned");
            // The stream of another rate rounds a jump off.
            assert!((last - turn).abs() < 0.05, "{why}: turned at {last}");
        }
    }
}

/// Where in the movie its sound and its picture are on output sample `at`, in seconds of a pass: the picture
/// by the plan it was last told.
fn movie_places(rig: &mut Rig, at: usize) -> (f64, f64) {
    let heard = movie_frame(rig.s.channel(0)[at]) / f64::from(RATE);
    let sent = rig.sent();
    let (began, offset, rate) = (sent.iter().rev())
        .find_map(|m| match m {
            ToStage::Play {
                at,
                offset,
                plan,
                glide,
                ..
            } => {
                let rate = (glide.as_ref()).map_or(plan[0].speed, |g| g.to);
                Some((*at, *offset, rate))
            }
            _ => None,
        })
        .unwrap();
    let on = (at as f64 - began as f64) / f64::from(RATE);
    (heard, (offset + on * rate).rem_euclid(1.0))
}

/// The flow "a live rate of a playing Audio and Video cue": sound and picture follow at once and together,
/// the times told and the ends go by it, the show keeps what it has, and the next start is as saved.
#[test]
fn osc_live_rate_leaves_the_show_alone() {
    const SEC: u64 = RATE as u64;
    let plays = PlayCount::Times(std::num::NonZeroU32::new(8).unwrap());
    let tune = wav(&ramp(10 * RATE as usize));
    let (mut rig, _) = movie_beside(1.0, false, plays, vec![audio(2, &tune, 1)]);
    let doc = |rig: &Rig| rig.s.control().doc(DocId(0)).unwrap().snapshot();
    let before = doc(&rig);
    assert!(!before.document.dirty);
    start(&mut rig.s, 1);
    let at = start(&mut rig.s, 2) as usize;
    rig.s.run(SEC / 2);
    let set = rig.s.now() as usize;
    for n in [1, 2] {
        osc(&mut rig, &format!("/cue/{n}/rate/live"), &[1.25]);
        osc(&mut rig, &format!("/cue/{n}/rate/+/0.25/live"), &[]);
        let told = osc(&mut rig, &format!("/cue/{n}/rate/live"), &[]);
        assert_eq!(told, Some(json!(1.5)));
    }
    rig.s.run(SEC);
    moves_at(&mut rig, 1.5, "live");
    let here = rig.s.now() as usize - 200;
    let (heard, seen) = movie_places(&mut rig, here);
    assert!((heard - seen).abs() < 0.02, "heard {heard}, seen {seen}");
    let ch = rig.s.channel(1);
    plays_at(&ch, at, set, 0.0, 1.0);
    let on = heard_at(&ch, set, 1.5);
    assert!(on - set < 1200, "heard {} samples later", on - set);
    plays_at(&ch, on + 200, ch.len() - 1, frame(ch[on + 200]), 1.5);

    let (place, _, left) = progress(&mut rig.s, 2);
    assert!((left - (10.0 - place) / 1.5).abs() < 0.02, "{left} left");
    rig.s.run(SEC / 10);
    // Eight passes, one second and a bit of them played by now.
    let (_, _, movie_left) = progress(&mut rig.s, 1);
    let passes = 8.0 - (0.5 + 1.1 * 1.5);
    assert!(
        (movie_left - passes / 1.5).abs() < 0.06,
        "{movie_left} left"
    );
    // Both were at the saved rate up to `on`.
    for (n, long) in [(1, 8 * SEC), (2, 10 * SEC)] {
        let ends = on as f64 + (long as f64 - (on - at) as f64) / 1.5;
        let ended = run_until_idle(&mut rig.s, id(n), 10 * SEC) as f64;
        assert!((ended - ends).abs() < 300.0, "{n}: {ended}, not {ends}");
    }

    rig.s.run(SEC / 4);
    let after = doc(&rig);
    assert_eq!(after.workspace, before.workspace);
    assert_eq!(after.revision, before.revision);
    assert!(!after.document.dirty && !after.document.can_undo);
    // At rest it is not kept either.
    osc(&mut rig, "/cue/2/rate/live", &[3.0]);
    assert_eq!(osc(&mut rig, "/cue/2/rate/live", &[]), Some(json!(1.0)));
    let again = start(&mut rig.s, 2) as usize;
    start(&mut rig.s, 1);
    rig.s.run(SEC);
    let ch = rig.s.channel(1);
    plays_at(&ch, again, ch.len(), 0.0, 1.0);
    assert!((heard_rate(&rig) - 1.0).abs() < 0.02);
    assert_eq!(rig.s.stalls(), 0);
}

/// The flow "a live rate of a loaded cue": it plays at that rate from its first sample, a movie's picture too.
#[test]
fn osc_live_rate_on_a_loaded_cue_is_heard_at_its_start() {
    let tune = wav(&ramp(10 * RATE as usize));
    let others = vec![audio(2, &tune, 1)];
    let (mut rig, _) = movie_beside(1.0, false, PlayCount::Endless, others);
    for n in [1, 2] {
        let load = TransportAction::Load {
            cue: id(n),
            at: 0.0,
        };
        rig.s.transport(load);
    }
    rig.s.run(u64::from(RATE) / 10);
    for n in [1, 2] {
        let address = format!("/cue/{n}/rate/live");
        osc(&mut rig, &address, &[2.0]);
        assert_eq!(osc(&mut rig, &address, &[]), Some(json!(2.0)));
    }
    rig.s.run(u64::from(RATE) / 10);
    start(&mut rig.s, 1);
    let at = start(&mut rig.s, 2) as usize;
    rig.s.run(u64::from(RATE) / 4);
    let ch = rig.s.channel(1);
    let on = heard_at(&ch, at + 40, 2.0) - at;
    assert!(
        on < 60,
        "heard at the live rate {on} samples after the start"
    );
    plays_at(&ch, at + 40, ch.len() - 1, 80.0, 2.0);
    let movie = rig.s.channel(0);
    let from = at + first_nonzero(&movie[at..]).unwrap();
    let rate = (movie_frame(movie[from + 400]) - movie_frame(movie[from + 100])) / 300.0;
    assert!(
        (rate - 2.0).abs() < 0.05,
        "the movie is first heard at {rate}"
    );
    let sent = rig.sent();
    let first = (sent.iter()).find_map(|m| match m {
        ToStage::Play { plan, .. } => Some(plan[0].speed),
        _ => None,
    });
    assert_eq!(first, Some(2.0), "the picture's first plan");
}

/// A movie started before its sound could be read at the live rate starts on time, picture and sound at the
/// saved rate, and both go over to the live one together.
#[test]
fn a_movie_does_not_wait_for_its_sound_at_a_live_rate() {
    for loaded in [0.0, 0.4] {
        let (mut rig, path) = movie_beside(1.0, false, PlayCount::Endless, Vec::new());
        let load = TransportAction::Load {
            cue: id(1),
            at: loaded,
        };
        rig.s.transport(load);
        rig.s.run(u64::from(RATE) / 10);
        gate(&path);
        osc(&mut rig, "/cue/1/rate/live", &[2.0]);
        let at = start(&mut rig.s, 1) as usize;
        rig.s.run_holding_prepared(u64::from(RATE) / 4);
        let ch = rig.s.channel(0);
        let on = first_nonzero(&ch[at..]).unwrap();
        let rate = (movie_frame(ch[at + 1_000]) - movie_frame(ch[at + 500])) / 500.0;
        assert!((rate - 1.0).abs() < 0.02, "at {rate}");
        let (heard, seen) = movie_places(&mut rig, at + 1_000);
        assert!((heard - seen).abs() < 0.02, "heard {heard}, seen {seen}");
        release(&path);
        rig.s.run(3 * u64::from(RATE));
        moves_at(&mut rig, 2.0, "read");
        let here = rig.s.now() as usize - 200;
        let (heard, seen) = movie_places(&mut rig, here);
        let apart = (heard - seen).abs();
        assert!(apart.min(1.0 - apart) < 0.02, "heard {heard}, seen {seen}");
        assert!(on < 100, "{on} samples late");
    }
}
