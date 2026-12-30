// SPDX-License-Identifier: GPL-3.0-or-later

//! The rise and the fall a playlist's crossfade gives each run of its cues
//! ([`Action::CrossVoice`]), kept beside the voices, by run: a voice's mixer has them only until
//! another takes the run over (a seek, a move to another device, an edit of its slices or rate), and
//! a run may be told of them before it has a voice at all (its file is still read, or its picture
//! opened). Without them such a voice would come in at full level.
//!
//! Kept as the mixer moves them: on the master clock, standing still in a pause.

use openlab_core::stage_link::ToStage;
use openlab_core::{CrossSide, CrossTo, PictureRamp};

use super::*;

/// One of the two gains.
#[derive(Clone, Debug)]
struct Side {
    track: Track,
    /// The curve `track` moves on, as a picture is told it.
    curve: RampCurve,
}

/// The two gains of one run.
#[derive(Clone, Debug)]
pub(super) struct Cross {
    cue: CueId,
    /// The sample the first of them was dated: the run's start, before which nothing is paused.
    since: SampleTime,
    /// Where a pause holds them.
    frozen: Option<SampleTime>,
    /// The sample from which the two tracks say what the gains are; before it, what they said then.
    stands: SampleTime,
    rise: Side,
    fall: Side,
}

impl Cross {
    fn new(cue: CueId, since: SampleTime, frozen: Option<SampleTime>) -> Self {
        let full = |target| Side {
            track: Track {
                target,
                from: 1.0,
                to: 1.0,
                start: since,
                fade: Fade::NONE,
                shape: None,
            },
            curve: RampCurve::LINEAR,
        };
        Self {
            cue,
            since,
            frozen,
            stands: since,
            rise: full(GainTarget::PlaylistRise),
            fall: full(GainTarget::PlaylistFall),
        }
    }

    fn side(&mut self, side: CrossSide) -> &mut Side {
        match side {
            CrossSide::Rise => &mut self.rise,
            CrossSide::Fall => &mut self.fall,
        }
    }

    /// The gain of `side` moves to `to` from where it is on `at`.
    fn take(
        &mut self,
        side: CrossSide,
        to: CrossTo,
        (at, frames): (SampleTime, SampleTime),
        curve: &RampCurve,
    ) {
        let (clock, stands) = (self.clock(at), self.stands);
        let of = self.side(side);
        of.curve = curve.clone();
        let track = &mut of.track;
        // One that stands still until then is told from before it.
        let moved =
            track.from != track.to && track.start.saturating_add(track.fade.frames) > stands;
        track.from = track.value(clock);
        (track.to, track.fade, track.shape) = match to {
            CrossTo::Here => (track.from, Fade::NONE, None),
            CrossTo::Silence | CrossTo::Full => {
                let (curve, shape) = on_curve(curve);
                let gain = if to == CrossTo::Full { 1.0 } else { 0.0 };
                (gain, Fade::new(frames, curve), shape)
            }
        };
        track.start = at;
        if moved {
            self.stands = stands.max(at);
        }
    }

    /// How far the gains have come on sample `at`.
    fn clock(&self, at: SampleTime) -> SampleTime {
        self.frozen.map_or(at, |held| at.min(held))
    }

    pub(super) fn pause(&mut self, at: SampleTime) {
        self.frozen = Some(at.max(self.since));
    }

    /// Goes on from its pause on sample `at`: a move under way as much later, one dated in the pause
    /// from here, as the mixer has it. Not before the pause, which may still be ahead.
    fn resume(&mut self, at: SampleTime) {
        let Some(held) = self.frozen.take() else {
            self.stands = self.stands.max(at);
            return;
        };
        self.stands = held;
        self.resumed_on(at);
    }

    /// Resumed on sample `at`, if that is later than [`Self::resume`] was told.
    pub(super) fn resumed_on(&mut self, at: SampleTime) {
        let was = self.stands;
        self.stands = was.max(at);
        for track in [&mut self.rise.track, &mut self.fall.track] {
            track.start = if track.start <= was {
                track.start.saturating_add(self.stands - was)
            } else {
                track.start.max(self.stands)
            };
        }
    }

    /// What a stage host is told of them for `picture`, in place of all it was told from then on.
    fn drawn(&self, picture: u64) -> ToStage {
        let at = self.frozen.unwrap_or(self.stands);
        let side = |of: &Side| {
            let t = &of.track;
            let gain = |v: f32| f64::from(v.clamp(0.0, 1.0));
            match self.frozen {
                Some(held) => PictureRamp::held(gain(t.value(held)), held),
                None => PictureRamp {
                    from: gain(t.from),
                    to: gain(t.to),
                    at: t.start,
                    frames: t.fade.frames,
                    curve: of.curve.clone(),
                    turn: None,
                    path: None,
                },
            }
        };
        ToStage::Cross {
            picture,
            at,
            rise: Box::new(side(&self.rise)),
            fall: Box::new(side(&self.fall)),
        }
    }

    /// The commands that put a voice's gain of `side` where it is on sample `at`, and on its way from
    /// there to end on its sample. What the mixer then has is what is kept: the rest of a move is one
    /// along the whole curve, as a Fade cue's is on a voice that takes over.
    fn given(&mut self, side: CrossSide, at: SampleTime) -> Vec<(SampleTime, Queued)> {
        let clock = self.clock(at);
        let playing = self.frozen.is_none();
        let track = &mut self.side(side).track;
        let ramp = |to, fade, shape| Queued::Ramp {
            target: track.target,
            gain: to,
            fade,
            shape,
        };
        let now = track.value(clock);
        let mut out = vec![(at, ramp(now, Fade::NONE, None))];
        let end = track.start.saturating_add(track.fade.frames);
        if clock < track.start {
            let rest = ramp(track.to, track.fade, track.shape.clone());
            out.push((track.start.max(at), rest));
        } else if end > clock {
            track.from = now;
            track.start = clock;
            track.fade = Fade::new(end - clock, track.fade.curve);
            out.push((at, ramp(track.to, track.fade, track.shape.clone())));
            if playing {
                self.stands = self.stands.max(at);
            }
        }
        out
    }

    /// [`Self::given`] of both, for a voice that starts on `at`: nothing for one that is full and stays.
    pub(super) fn given_at_start(&mut self, at: SampleTime) -> Vec<(SampleTime, Queued)> {
        let clock = self.clock(at);
        let mut out = Vec::new();
        for side in [CrossSide::Rise, CrossSide::Fall] {
            let track = &self.side(side).track;
            if track.to != 1.0 || track.value(clock) != 1.0 {
                out.append(&mut self.given(side, at));
            }
        }
        out
    }
}

impl Voices {
    /// Before `action` is carried out: the gains of the playlists' runs are kept up with it, whether
    /// its run has a voice or not.
    pub fn follow_cross(&mut self, action: &Action, now: SampleTime, floor: Option<SampleTime>) {
        let soonest = |at: SampleTime| if floor.is_none() { at.max(now) } else { at };
        match action {
            Action::CrossVoice {
                cue,
                run,
                at,
                side,
                to,
                frames,
                curve,
            } => {
                let rec = self.by_run.get(run).and_then(|id| self.recs.get(id));
                let paused = rec.is_some_and(|r| match r.phase {
                    Phase::Waiting { paused, .. } => paused,
                    _ => r.paused_at.is_some(),
                });
                (self.crosses.entry(*run))
                    .or_insert_with(|| Cross::new(*cue, *at, paused.then_some(*at)))
                    .take(*side, *to, (*at, *frames), curve);
            }
            Action::PauseVoice { run, at, .. } => {
                if let Some(cross) = self.crosses.get_mut(run) {
                    cross.pause(soonest(*at));
                }
            }
            Action::ResumeVoice {
                run, paused, at, ..
            } => {
                if let Some(mut cross) = self.crosses.remove(paused) {
                    cross.resume(soonest(*at));
                    self.crosses.insert(*run, cross);
                }
            }
            Action::SeekVoice { run, from, .. } | Action::RelocateVoice { run, from, .. } => {
                if let Some(cross) = self.crosses.remove(from) {
                    self.crosses.insert(*run, cross);
                }
            }
            _ => {}
        }
    }

    /// The gain of `side` of run `run` moves as [`Self::follow_cross`] was told, from sample `at`: what
    /// sounds of the run is sent it. A voice still to start is given it then ([`Self::try_start`]).
    pub(super) fn cross(
        &mut self,
        run: RunId,
        side: CrossSide,
        at: SampleTime,
        env: &Env<'_>,
        fx: &mut Effects,
    ) {
        let Some(&id) = self.by_run.get(&run) else {
            return;
        };
        let mut heard = self.trailing(run);
        // Of a take-over still waiting, the voice that plays on until then.
        heard.push(self.sounding_for(id));
        heard.retain(|v| {
            let rec = self.recs.get(v);
            rec.is_none_or(|r| matches!(r.phase, Phase::Playing))
        });
        let began = heard.iter().filter_map(|v| self.recs.get(v));
        let on = began.map(VoiceRec::began).fold(env.soonest(at), u64::max);
        let Some(cross) = self.crosses.get_mut(&run).filter(|_| !heard.is_empty()) else {
            return;
        };
        let track = &cross.side(side).track;
        let moves = if on == at {
            let whole = Queued::Ramp {
                target: track.target,
                gain: track.to,
                fade: track.fade,
                shape: track.shape.clone(),
            };
            vec![(at, whole)]
        } else {
            // Dated in the past, or before the voice began: it joins where the clock is.
            cross.given(side, on)
        };
        for voice in heard {
            let sent = moves.iter().cloned();
            fx.commands
                .extend(sent.map(|(at, cmd)| (at, queued(voice, cmd))));
        }
    }

    pub fn has_crosses(&self) -> bool {
        !self.crosses.is_empty()
    }

    /// What the stage host is told of the gains of run `run`, whose picture is `picture`; `None`: no
    /// playlist moves them.
    pub fn picture_cross(&self, run: RunId, picture: u64) -> Option<ToStage> {
        Some(self.crosses.get(&run)?.drawn(picture))
    }

    /// The picture of run `run` is held on sample `at`, and its gains with it.
    pub fn hold_cross(&mut self, run: RunId, at: SampleTime) {
        if let Some(cross) = self.crosses.get_mut(&run) {
            cross.pause(at);
        }
    }

    /// Lets go of the gains of runs that are over.
    pub fn end_crosses(&mut self, engine: &CueEngine) {
        let by_run = &self.by_run;
        (self.crosses)
            .retain(|run, cross| by_run.contains_key(run) || engine.runs_action(cross.cue, *run));
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};

    use openlab_core::protocol::{ClientMessage, TransportAction};
    use openlab_core::{Command, CueProperty, FadeCurve, LevelParam};

    use super::*;
    use crate::control::offline::OfflineShow;
    use crate::control::tests::memo_workspace;
    use crate::control::{ControlConfig, DocId};

    /// The crossfade: one second.
    const X: u64 = 8000;

    fn cue() -> CueId {
        CueId(uuid::Uuid::from_u128(1))
    }

    /// Twenty seconds of full scale: what is heard is the gain.
    fn wav() -> tempfile::TempPath {
        let samples = 20 * 8000_u32;
        let mut v = b"RIFF".to_vec();
        v.extend((36 + samples * 4).to_le_bytes());
        v.extend(b"WAVEfmt ");
        v.extend(16_u32.to_le_bytes());
        for half in [3_u16, 1] {
            v.extend(half.to_le_bytes());
        }
        for word in [8000_u32, 32_000] {
            v.extend(word.to_le_bytes());
        }
        for half in [4_u16, 32] {
            v.extend(half.to_le_bytes());
        }
        v.extend(b"data");
        v.extend((samples * 4).to_le_bytes());
        v.extend((0..samples).flat_map(|_| 1.0_f32.to_le_bytes()));
        let mut file = tempfile::Builder::new().suffix(".wav").tempfile().unwrap();
        std::io::Write::write_all(&mut file, &v).unwrap();
        file.into_temp_path()
    }

    struct Rig {
        s: OfflineShow,
        file: PathBuf,
        _file: tempfile::TempPath,
    }

    impl Rig {
        fn new(configure: impl FnOnce(&mut ControlConfig)) -> Self {
            let file = wav();
            let mut ws = memo_workspace(0.0);
            let patch = PatchId(uuid::Uuid::from_u128(5));
            let list = ws.cue_lists[0].id;
            let network = openlab_core::NetworkPatchId(patch.0);
            ws.patches = Workspace::new_empty(ws.id, list, patch, network).patches;
            let none = FadeSpec {
                duration: 0.0,
                curve: FadeCurve::Linear,
            };
            ws.cue_lists[0].cues[0].id = cue();
            ws.cue_lists[0].cues[0].kind = CueKind::Audio {
                fade_shape: None,
                media: Some(openlab_core::MediaRef::new(file.to_str().unwrap())),
                patch,
                start_time: 0.0,
                end_time: None,
                fade_in: none,
                fade_out: none,
                slices: vec![],
                last_slice_play_count: 1.into(),
                levels: Box::new(CueLevels {
                    master_db: 0.0,
                    outputs: vec![openlab_core::CueOutput {
                        db: 0.0,
                        mute: false,
                    }],
                    crosspoints: vec![openlab_core::Crosspoint {
                        input: 0,
                        output: 0,
                        db: 0.0,
                        mute: false,
                    }],
                    gangs: vec![],
                    input_db: vec![],
                    trim_db: 0.0,
                    output_trim_db: vec![],
                }),
                preload: false,
                rate: 1.0,
                preserve_pitch: false,
                effects: Default::default(),
            };
            let mixer = openlab_audio::MixerConfig {
                sample_rate: 8000,
                max_block_frames: 64,
                max_voices: 8,
                patches: 2,
                ..openlab_audio::MixerConfig::default()
            };
            let mut config = ControlConfig::new(8000, 64);
            config.mixer_patches = 2;
            config.devices = vec![openlab_core::DeviceInfo {
                name: "Dev".into(),
                output_channels: 2,
            }];
            configure(&mut config);
            Self {
                s: OfflineShow::new(ws, mixer, config).unwrap(),
                file: file.to_path_buf(),
                _file: file,
            }
        }

        /// A show whose file is read, its cue started, rising on `curve` from its start: the sample.
        fn rising(curve: FadeCurve) -> (Self, u64) {
            let mut rig = Self::new(|_| ());
            rig.s.settle_media();
            rig.s.run(640);
            let at = rig.start();
            rig.rise(at, curve);
            (rig, at)
        }

        fn act(&mut self, action: TransportAction) {
            self.s.transport(action);
        }

        fn start(&mut self) -> u64 {
            let at = self.s.now();
            let (cue, audition) = (cue(), false);
            self.act(TransportAction::Start { cue, audition });
            at
        }

        fn run_now(&self) -> RunId {
            self.s.control().engine().run_of(cue()).unwrap()
        }

        /// The voice the cue's run has, if any.
        fn voice(&mut self) -> Option<VoiceId> {
            let run = self.run_now();
            let cx = self.s.control_mut().cx_of(DocId(0)).unwrap();
            cx.doc.voices.by_run.get(&run).copied()
        }

        fn execute(&mut self, actions: &[Action]) {
            let mut cx = self.s.control_mut().cx_of(DocId(0)).unwrap();
            let now = cx.now();
            cx.execute(actions, now);
        }

        fn cross(&mut self, at: u64, side: CrossSide, to: CrossTo, frames: u64, curve: FadeCurve) {
            let action = Action::CrossVoice {
                cue: cue(),
                run: self.run_now(),
                at,
                side,
                to,
                frames,
                curve: RampCurve::Standard(curve),
            };
            self.execute(&[action]);
        }

        /// What a playlist tells of a child that starts on `at`.
        fn rise(&mut self, at: u64, curve: FadeCurve) {
            self.cross(at, CrossSide::Rise, CrossTo::Silence, 0, curve);
            self.cross(at, CrossSide::Rise, CrossTo::Full, X, curve);
        }

        fn edit(&mut self, field: &str, value: serde_json::Value) {
            let id = self.s.request_id();
            let value = [(field.to_owned(), value)].into_iter().collect();
            let property = CueProperty::KindFields { value };
            let replies = self.s.send(ClientMessage::Command {
                id,
                command: Box::new(Command::SetCueProperty {
                    id: cue(),
                    property,
                }),
                coalesce: None,
            });
            assert!(format!("{replies:?}").contains("Ok("), "{replies:?}");
        }

        fn feed(&mut self, input: Input) {
            let mut cx = self.s.control_mut().cx_of(DocId(0)).unwrap();
            let now = cx.now();
            cx.feed(input, now);
        }

        /// From `from` on, the sound is `gain` of each sample.
        fn hears(&self, from: u64, to: u64, gain: impl Fn(u64) -> f64) {
            let heard = self.s.channel(0);
            for t in from..to {
                let (got, want) = (f64::from(heard[t as usize]), gain(t));
                assert!((got - want).abs() < 2e-3, "on {t}: {got}, not {want}");
            }
        }
    }

    /// A straight rise from `at`.
    fn up(at: u64) -> impl Fn(u64) -> f64 {
        move |t| (t.saturating_sub(at) as f64 / X as f64).min(1.0)
    }

    /// The way there and back: on the curve to the sample, half way at 0.5; the fall multiplies it; a rise
    /// cut short by the next cue falls from the level it had, with no jump.
    #[test]
    fn a_run_rises_and_falls_and_turns_round_from_where_it_is() {
        let (mut rig, at) = Rig::rising(FadeCurve::SCurve);
        rig.s.run(X / 2);
        let turn = rig.s.now();
        rig.cross(turn, CrossSide::Rise, CrossTo::Here, 0, FadeCurve::SCurve);
        rig.cross(
            turn,
            CrossSide::Fall,
            CrossTo::Silence,
            X,
            FadeCurve::SCurve,
        );
        rig.s.run(X + 640);
        let s = |t: f64| Curve::SCurve.shape(t.clamp(0.0, 1.0));
        rig.hears(at, turn + X + 400, |t| {
            let on = |from: u64| t.saturating_sub(from) as f64 / X as f64;
            s(on(at).min(on(at).min((turn - at) as f64 / X as f64))) * (1.0 - s(on(turn)))
        });
        assert!((rig.s.channel(0)[(at + X / 2) as usize] - 0.5).abs() < 2e-3);
    }

    /// Every voice that takes the run over goes on with its rise where the clock is, and with the fall
    /// it is told of meanwhile.
    #[test]
    fn a_voice_that_takes_over_goes_on_with_the_rise_and_the_fall() {
        type Take = fn(&mut Rig);
        let paths: [(&str, Take); 6] = [
            ("seek", |r| {
                r.act(TransportAction::Seek {
                    cue: cue(),
                    position: 5.0,
                });
            }),
            ("edited rate", |r| r.edit("rate", 1.5.into())),
            ("edited slices", |r| {
                r.edit(
                    "slices",
                    serde_json::json!([{ "time": 1.0, "play_count": 3 }]),
                );
            }),
            ("live rate", |r| {
                r.feed(Input::SetLive {
                    cue: cue(),
                    values: vec![(LevelParam::Rate, 2.0)],
                });
            }),
            ("gliding rate", |r| {
                let run = r.run_now();
                let at = r.s.now();
                r.execute(&[Action::Ramp {
                    cue: cue(),
                    run,
                    at,
                    param: LevelParam::Rate,
                    gain: 2.0,
                    frames: 2 * X,
                    curve: RampCurve::LINEAR,
                }]);
            }),
            ("device move", |r| {
                let run = r.run_now();
                r.feed(Input::DeviceMoved { cue: cue(), run });
            }),
        ];
        for (name, take) in paths {
            let (mut rig, at) = Rig::rising(FadeCurve::Linear);
            rig.s.run(X / 4);
            let first = rig.voice().unwrap();
            take(&mut rig);
            // While the voice before it may still play.
            let fall = rig.s.now() + 64;
            rig.cross(
                fall,
                CrossSide::Fall,
                CrossTo::Silence,
                2 * X,
                FadeCurve::Linear,
            );
            rig.s.run(X / 2);
            assert_ne!(rig.voice().unwrap(), first, "{name}: no voice took over");
            rig.s.run(2 * X);
            let down = |t: u64| 1.0 - (t.saturating_sub(fall) as f64 / (2 * X) as f64).min(1.0);
            rig.hears(at, fall + 2 * X, |t| up(at)(t) * down(t));
        }
    }

    /// A pause holds the rise, a seek in it too; the run goes on with what was left of it.
    #[test]
    fn a_pause_holds_the_rise_and_the_resume_goes_on_with_it() {
        for seek in [false, true] {
            let (mut rig, at) = Rig::rising(FadeCurve::Linear);
            rig.s.run(X / 4);
            let paused = rig.s.now();
            rig.act(TransportAction::Pause { cue: cue() });
            rig.s.run(X);
            if seek {
                rig.act(TransportAction::Seek {
                    cue: cue(),
                    position: 5.0,
                });
                rig.s.run(X);
            }
            let resumed = rig.s.now();
            rig.act(TransportAction::Resume { cue: cue() });
            rig.s.run(2 * X);
            // Past the declick of the resume.
            rig.hears(resumed + 400, resumed + X + 400, |t| {
                up(at)(t - (resumed - paused))
            });
        }
    }

    static HELD: AtomicBool = AtomicBool::new(true);

    fn held_probe(path: &Path) -> Result<openlab_audio::Probed, openlab_audio::MediaError> {
        crate::spin::spin_until("the test lets the file be read", || {
            !HELD.load(Ordering::Acquire)
        });
        openlab_audio::probe(path)
    }

    /// A start held up by its file joins the rise where the clock is; it does not begin it late.
    #[test]
    fn a_start_held_by_its_file_joins_the_rise_where_the_clock_is() {
        let mut rig = Rig::new(|c| c.probe = held_probe);
        rig.s.run_unsettled(640);
        let at = rig.start();
        rig.rise(at, FadeCurve::Linear);
        rig.s.run_unsettled(X / 4);
        HELD.store(false, Ordering::Release);
        rig.s.settle_media();
        let late = rig.s.now();
        rig.s.run(X);
        assert!(rig.s.channel(0)[..late as usize].iter().all(|x| *x == 0.0));
        rig.hears(late + 64, late + X - 64, up(at));
    }

    /// A run told of its rise before it has a voice (its picture is still opened) has it where the clock
    /// is once it gets one, as one whose start and rise are both worked out late does; it is forgotten
    /// once the run is over.
    #[test]
    fn a_run_without_a_voice_yet_keeps_its_rise_for_it() {
        for early in [true, false] {
            let mut rig = Rig::new(|_| ());
            rig.s.settle_media();
            rig.s.run(640);
            let at = rig.start();
            let (cue, run) = (cue(), rig.run_now());
            let stop = Action::StopVoice {
                cue,
                run,
                at,
                fade: None,
                ring: false,
            };
            rig.execute(&[stop, Action::UnloadVoice { cue, run }]);
            assert_eq!(rig.voice(), None);
            if early {
                rig.rise(at, FadeCurve::Linear);
            }
            rig.s.run(X / 4);
            let on = rig.s.now();
            let offset = 0;
            rig.execute(&[Action::StartVoice {
                cue,
                run,
                at: if early { on } else { at },
                offset,
            }]);
            if !early {
                rig.rise(at, FadeCurve::Linear);
            }
            rig.s.run(X);
            rig.hears(on + 64, on + X - 64, up(at));
            rig.act(TransportAction::HardStopAll);
            rig.s.run(640);
            let cx = rig.s.control_mut().cx_of(DocId(0)).unwrap();
            assert!(cx.doc.voices.crosses.is_empty());
        }
    }

    /// A move that cannot be made leaves the voice that plays its rise, and it takes the fall.
    #[test]
    fn a_voice_that_keeps_its_run_keeps_the_rise() {
        let (mut rig, at) = Rig::rising(FadeCurve::Linear);
        rig.s.run(X / 4);
        let first = rig.voice().unwrap();
        std::fs::remove_file(&rig.file).unwrap();
        rig.act(TransportAction::Seek {
            cue: cue(),
            position: 5.0,
        });
        rig.s.run(X / 4);
        assert_eq!(rig.voice(), Some(first), "the seek was given up");
        let fall = rig.s.now();
        rig.cross(
            fall,
            CrossSide::Fall,
            CrossTo::Silence,
            X,
            FadeCurve::Linear,
        );
        rig.s.run(X);
        let down = |t: u64| 1.0 - (t.saturating_sub(fall) as f64 / X as f64);
        rig.hears(at, fall + X - 64, |t| up(at)(t) * down(t));
    }

    /// A Timecode cue's signal is never turned down, not by its playlist either: damaged timecode.
    #[test]
    fn a_timecode_cue_neither_rises_nor_falls() {
        let mut rig = Rig::new(|_| ());
        let patch = rig.s.control().workspace().patches[0].id;
        let cx = rig.s.control_mut().cx_of(DocId(0)).unwrap();
        let mut edit = cx.doc.model.edit();
        edit.cue_lists[0].cues[0].kind = CueKind::Timecode {
            patch,
            channel: 1,
            rate: openlab_core::TimecodeRate::Fps25,
            start_frame: 0,
            end_frame: None,
        };
        drop(edit);
        rig.s.run(640);
        let at = rig.start();
        let (cue, run, offset) = (cue(), rig.run_now(), 0);
        rig.execute(&[Action::UnloadVoice { cue, run }]);
        rig.rise(at, FadeCurve::Linear);
        rig.execute(&[Action::StartVoice {
            cue,
            run,
            at,
            offset,
        }]);
        rig.s.run(1280);
        let heard = rig.s.channel(0)[at as usize + 64..at as usize + 640].to_vec();
        let peak = heard.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.05, "{peak}");
    }

    /// An auditioned run has the gains it is told of, on its own voice.
    #[test]
    fn an_audition_has_its_own_rise() {
        let (mut rig, at) = Rig::rising(FadeCurve::Linear);
        let mut cx = rig.s.control_mut().cx_of(DocId(0)).unwrap();
        assert_eq!(cx.doc.voices.crosses.len(), 1);
        let cross = Action::CrossVoice {
            cue: cue(),
            run: RunId(1 << 40),
            at,
            side: CrossSide::Rise,
            to: CrossTo::Silence,
            frames: 0,
            curve: RampCurve::LINEAR,
        };
        cx.with_auditions(at, |voices, _, env, fx| {
            let outputs = openlab_core::AuditionOutputs::default();
            voices.apply_audition(&outputs, cue(), &cross, env, fx);
            assert_eq!(voices.crosses.len(), 1);
        });
        assert_eq!(cx.doc.voices.crosses.len(), 1);
    }
}
