// SPDX-License-Identifier: GPL-3.0-or-later

//! The output devices the engine plays on (AUD-02): one entry per open device, each with its
//! own mixer and device supervisor. Entry 0 is the primary device, opened at start; the others
//! open when a patch is mapped to them and close when none is (once no voice plays there). A
//! voice plays in the mixer of its patch's device, chosen at its start; every later command of
//! it goes to that mixer.
//!
//! **Clock.** The engine's time (the master clock) is the primary device's sample counter while
//! that device plays, so timing on it stays sample-accurate. Another device's commands are dated
//! by translation from one pair of counter reads: `local = local_rendered + (at -
//! master_rendered) × local rate / master rate`; its events come back through the inverse.
//! Simultaneous starts on two devices land within one buffer of each other.
//!
//! **Rates.** Each device runs at its own rate (the primary's when it can) with its own mixer.
//! Everything the control thread counts is in frames of the master clock (the primary's rate);
//! a command routed to a device at another rate has its frame counts (fades, trims) converted
//! to that device's frames here, the one place every voice command passes. A voice's stream and
//! slice table are made at its device's rate when it is prepared.
//! While the primary device is away and another plays, the master clock carries on from the
//! monotonic wall clock, from the last sample the primary rendered; when it returns its counter
//! is offset to continue from there. With no device playing, the clock stands still (nothing
//! can play). It never goes back.
//!
//! **Drift.** Another device's clock is never exactly the master's: its voices, dated once on
//! the master clock, run ahead of it (or behind) by as much as the two clocks drift apart while
//! they play. How far is followed per device from the same counter pairs, smoothed
//! ([`Skew`]), and told per voice ([`Outputs::drift`]), so what follows a voice's sound (its
//! picture) can follow that device's clock instead of the master's.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use openlab_audio::{CommandKind, EffectCommand, Event, MixerController, VoiceId};
use openlab_core::SampleTime;
use openlab_core::protocol::OutputState;

use super::Backend;
use super::devices::{OutputKey, WallClock};

/// Most output devices open at once (the primary included).
pub const MAX_OUTPUTS: usize = 16;

/// One open output device.
pub(super) struct Output {
    /// The device's name, as patch mappings name it.
    pub name: String,
    pub mixer: MixerController,
    pub backend: Backend,
}

impl Output {
    /// The device plays (always, for the offline driver).
    pub fn is_up(&self) -> bool {
        match &self.backend {
            Backend::Device(d) => d.is_playing(),
            Backend::Offline => true,
        }
    }

    /// Where the device is, as `status.outputs` and `list_devices` report it.
    pub fn state(&self) -> OutputState {
        let Backend::Device(d) = &self.backend else {
            return OutputState::Up;
        };
        if d.unrecoverable().is_some() {
            OutputState::Failed
        } else if d.is_parked() {
            OutputState::Closed
        } else if d.is_reconfiguring() {
            OutputState::Reconfiguring
        } else if !d.has_opened() || d.is_resuming() {
            OutputState::Opening
        } else if d.is_down() {
            OutputState::Lost
        } else {
            OutputState::Up
        }
    }

    /// Frames per callback of its stream, if known.
    pub fn block(&self) -> Option<u64> {
        match &self.backend {
            Backend::Device(d) => d.info().block_frames.map(u64::from),
            Backend::Offline => None,
        }
    }
}

/// Where the master clock's time comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock {
    /// The primary's counter plus `Outputs::offset`.
    Primary,
    /// The wall clock since `since`, from `base` (the primary is away, another device plays).
    Wall { base: SampleTime, since: Instant },
    /// Stands at `base`: no device plays.
    Frozen { base: SampleTime },
}

/// The longest step of the wall clock between two looks that is show time. The loop looks every few
/// milliseconds: past this the computer slept (on Windows this clock counts on meanwhile), and the show
/// stood still as it does on a device, so nothing falls due at once as it wakes.
const WALL_GAP: Duration = Duration::from_secs(2);

/// The engine's output devices and its master clock.
pub(super) struct Outputs {
    /// Output 0.
    primary: Output,
    /// Outputs 1, 2, ... in the order they opened (never removed in a run).
    others: Vec<Output>,
    /// Master time less the primary's counter (grows each time the primary returns from an
    /// outage the clock ran through).
    offset: SampleTime,
    clock: Clock,
    /// The wall clock the master clock runs on while the primary is away (the primary
    /// device's policy clock; none for the offline driver, which never loses its device).
    wall: Option<WallClock>,
    /// The wall clock when the master clock last followed it ([`WALL_GAP`]).
    wall_seen: Option<Instant>,
    rate: u32,
    /// Each output's mixer rate, by key (the primary's is `rate`).
    rates: Vec<u32>,
    /// The voices in the mixers. A voice not here plays on the primary.
    voices: HashMap<VoiceId, OnOutput>,
    /// The latest local sample a start, pause, resume or stop of any voice was dated, by key: a
    /// sweep of a show ([`Outputs::sweep_dates`]) comes after them all.
    latest: Vec<SampleTime>,
    /// How far each output's clock is from the master's, by key (none for the primary, or
    /// before its first reading).
    skews: Vec<Option<Skew>>,
}

/// A voice in an output's mixer.
#[derive(Clone, Copy, Debug)]
struct OnOutput {
    key: OutputKey,
    /// The local sample its start, or its latest pause or resume, is dated: the mixer does not
    /// know the voice before it (or not by this id), so nothing for it is dated earlier.
    began: SampleTime,
    /// The last local sample a command that only changes how it sounds was dated: on another
    /// device than the primary those never go backwards, though its counter is read anew for
    /// each batch. No stop, pause or resume waits for them.
    last: SampleTime,
    /// Its device's [`Skew`] when it started, less any drift it carried from before a pause:
    /// its drift while it plays is the skew now less this. None until the device's first
    /// reading (a voice dated on a device still opening): its drift starts there.
    base: Option<f64>,
    /// Its drift when it paused (it plays nothing, so the clocks drifting meanwhile do not
    /// move it).
    paused: Option<f64>,
}

/// How a command is dated against the others of its voice ([`Outputs::voice_date`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dating {
    /// Its start, a pause or a resume.
    Begins,
    /// A stop or a release.
    Ends,
    /// Anything that changes how it sounds.
    Changes,
}

/// How long the smoothing of a device's clock against the master's takes to follow a change:
/// its counters are read between callbacks, so a reading is off by up to a buffer of each,
/// while the clocks drift by parts per million.
const SKEW_SMOOTHING_S: f64 = 2.0;

/// Where another device's clock is against the master's, in master frames: its counter (at the
/// master rate) less the master's, read in pairs, smoothed over [`SKEW_SMOOTHING_S`]. Only its
/// changes mean anything: by as much as it grows, a voice on that device has played more than
/// the master clock has counted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Skew {
    frames: f64,
    /// The master sample of the last reading.
    at: SampleTime,
    /// The device stopped playing since (lost, reopening, a buffer change): its counter stood
    /// while the master clock ran, which is no drift.
    gap: bool,
}

/// What a reading did to a device's [`Skew`].
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    /// The first: the skew is taken as read.
    First,
    /// The first after a gap: the skew jumped by this, which is not drift.
    Jumped(f64),
    /// Smoothed in, or nothing to take in.
    Followed,
}

impl Skew {
    /// Takes in a reading: the device has rendered `local` frames at `local_rate` when the master
    /// clock is at `master` (at `master_rate`).
    fn observe(
        this: &mut Option<Self>,
        master: SampleTime,
        local: SampleTime,
        master_rate: u32,
        local_rate: u32,
    ) -> Reading {
        if local_rate == 0 || master_rate == 0 {
            return Reading::Followed;
        }
        let raw = local as f64 * f64::from(master_rate) / f64::from(local_rate) - master as f64;
        match this {
            None => {
                *this = Some(Skew {
                    frames: raw,
                    at: master,
                    gap: false,
                });
                Reading::First
            }
            Some(s) if s.gap => {
                let jump = raw - s.frames;
                *s = Skew {
                    frames: raw,
                    at: master,
                    gap: false,
                };
                Reading::Jumped(jump)
            }
            Some(s) if master > s.at => {
                let span = (master - s.at) as f64 / f64::from(master_rate);
                let weight = (span / SKEW_SMOOTHING_S).min(1.0);
                s.frames += (raw - s.frames) * weight;
                s.at = master;
                Reading::Followed
            }
            Some(_) => Reading::Followed,
        }
    }
}

impl Outputs {
    pub fn new(primary: Output, rate: u32) -> Self {
        let wall = match &primary.backend {
            Backend::Device(d) => Some(d.wall()),
            Backend::Offline => None,
        };
        Self {
            primary,
            others: Vec::new(),
            offset: 0,
            clock: Clock::Primary,
            wall,
            wall_seen: None,
            rate,
            rates: vec![rate],
            voices: HashMap::new(),
            latest: vec![0],
            skews: vec![None],
        }
    }

    /// Each output's rate, by key: the frames of its mixer, streams and commands.
    pub fn rates(&self) -> &[u32] {
        &self.rates
    }

    /// Output `key`'s rate (the master clock's for an unknown key).
    pub fn rate_of(&self, key: OutputKey) -> u32 {
        self.rates.get(key).copied().unwrap_or(self.rate)
    }

    pub fn primary(&self) -> &Output {
        &self.primary
    }

    #[cfg(test)]
    pub fn primary_mut(&mut self) -> &mut Output {
        &mut self.primary
    }

    pub fn get(&self, key: OutputKey) -> Option<&Output> {
        match key {
            0 => Some(&self.primary),
            k => self.others.get(k - 1),
        }
    }

    pub fn get_mut(&mut self, key: OutputKey) -> Option<&mut Output> {
        match key {
            0 => Some(&mut self.primary),
            k => self.others.get_mut(k - 1),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (OutputKey, &Output)> {
        std::iter::once(&self.primary)
            .chain(&self.others)
            .enumerate()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Output> {
        std::iter::once(&mut self.primary).chain(&mut self.others)
    }

    pub fn len(&self) -> usize {
        self.others.len() + 1
    }

    /// The output playing on device `name`, if one is open (or opening).
    pub fn by_name(&self, name: &str) -> Option<OutputKey> {
        self.iter().find(|(_, o)| o.name == name).map(|(k, _)| k)
    }

    /// Adds an output; `None` when [`MAX_OUTPUTS`] are open.
    pub fn add(&mut self, output: Output) -> Option<OutputKey> {
        if self.len() >= MAX_OUTPUTS {
            return None;
        }
        self.rates.push(output.mixer.sample_rate());
        self.skews.push(None);
        self.latest.push(0);
        self.others.push(output);
        Some(self.others.len())
    }

    /// The key the next output added gets.
    pub fn next_key(&self) -> OutputKey {
        self.len()
    }

    /// The master clock: samples of show time rendered.
    pub fn rendered(&self) -> SampleTime {
        match self.clock {
            Clock::Primary => self
                .primary()
                .mixer
                .samples_rendered()
                .saturating_add(self.offset),
            Clock::Wall { base, since } => base.saturating_add(self.wall_samples(since)),
            Clock::Frozen { base } => base,
        }
    }

    /// The master sample the primary device's output gives the listener at host time `now_ns`
    /// (`openlab_audio::host_now_ns`), from its latest clock anchor, never past what is
    /// rendered. `None` while the master clock is not the primary's or the primary gives no
    /// timestamps (a host without them, the offline driver, a virtual device).
    pub fn heard_at(&self, now_ns: u64) -> Option<SampleTime> {
        if self.clock != Clock::Primary || !self.primary.is_up() {
            return None;
        }
        let Backend::Device(d) = &self.primary.backend else {
            return None;
        };
        let anchor = d.info().monitor.clock_anchor()?;
        let heard = anchor
            .sample_at(now_ns, self.rate)
            .saturating_add(self.offset);
        Some(heard.min(self.rendered()))
    }

    /// The master clock stands still: no device plays.
    pub fn is_frozen(&self) -> bool {
        matches!(self.clock, Clock::Frozen { .. })
    }

    /// The master clock runs on the wall clock (the primary is away, another device plays).
    pub fn on_wall_clock(&self) -> bool {
        matches!(self.clock, Clock::Wall { .. })
    }

    /// The primary is a device that has never opened ([`super::devices::start_waiting`]).
    fn primary_never_played(&self) -> bool {
        matches!(&self.primary.backend, Backend::Device(d) if !d.has_opened())
    }

    fn wall_samples(&self, since: Instant) -> SampleTime {
        let Some(wall) = &self.wall else { return 0 };
        let elapsed = (self.awake(wall())).saturating_duration_since(since);
        let samples = elapsed.as_nanos() * u128::from(self.rate) / 1_000_000_000;
        u64::try_from(samples).unwrap_or(u64::MAX)
    }

    /// `now`, or the last look at the wall clock if the computer slept since.
    fn awake(&self, now: Instant) -> Instant {
        let slept = |seen: &Instant| now.saturating_duration_since(*seen) > WALL_GAP;
        self.wall_seen.filter(slept).unwrap_or(now)
    }

    /// Follows the devices: the master clock comes from the primary while it plays, from the
    /// wall clock while it is away and another device plays (or it has never played), and
    /// stands still while none does. Called each tick and after every device event; the value never goes back.
    pub fn follow_clock(&mut self) {
        let primary_up = self.primary().is_up();
        // A primary that has never played (the engine started with no device) holds no clock
        // to stand on: the show's waits run on the wall clock, as with another device playing.
        let others_up = self.others.iter().any(Output::is_up) || self.primary_never_played();
        let now = self.rendered();
        let wall_now = self.wall.as_ref().map(|w| w());
        let slept = wall_now.is_some_and(|now| self.awake(now) != now);
        self.clock = match (self.clock, primary_up) {
            (Clock::Primary, true) => Clock::Primary,
            (_, true) => {
                // The primary is back: its counter, offset to go on from here.
                self.offset = now.saturating_sub(self.primary().mixer.samples_rendered());
                Clock::Primary
            }
            (Clock::Wall { .. }, false) if others_up && !slept => self.clock,
            (_, false) => match wall_now {
                Some(since) if others_up => Clock::Wall { base: now, since },
                _ => Clock::Frozen { base: now },
            },
        };
        self.wall_seen = wall_now;
        for key in 1..self.len() {
            self.observe_skew(key);
        }
    }

    /// Reads output `key`'s counter against the master clock into its [`Skew`], while it plays
    /// and the master clock runs. A voice dated before the device's first reading starts its
    /// drift there; a jump after a gap moves every voice's base with it, so it counts as no
    /// drift.
    fn observe_skew(&mut self, key: OutputKey) {
        if key == 0 || self.is_frozen() {
            return;
        }
        let master = self.rendered();
        let Some(o) = self.get(key) else {
            return;
        };
        if !o.is_up() {
            if let Some(Some(skew)) = self.skews.get_mut(key) {
                skew.gap = true;
            }
            return;
        }
        let (local, local_rate) = (o.mixer.samples_rendered(), o.mixer.sample_rate());
        let Some(skew) = self.skews.get_mut(key) else {
            return;
        };
        let reading = Skew::observe(skew, master, local, self.rate, local_rate);
        let now = skew.map(|s| s.frames);
        let on = self.voices.values_mut().filter(|v| v.key == key);
        match reading {
            Reading::First => on.for_each(|v| v.base = v.base.or(now)),
            Reading::Jumped(jump) => on.for_each(|v| v.base = v.base.map(|b| b + jump).or(now)),
            Reading::Followed => {}
        }
    }

    /// Output `key`'s smoothed skew now, in master frames (none before its first reading).
    fn skew_of(&self, key: OutputKey) -> Option<f64> {
        self.skews.get(key).copied().flatten().map(|s| s.frames)
    }

    /// How many master frames of its sound voice `voice` has played more than the master clock
    /// has counted since it started (fewer: negative), from its device's clock drifting against
    /// the master's; a pause holds it. Always 0 on the primary, whose clock the master is.
    pub fn drift(&self, voice: VoiceId) -> f64 {
        let Some(v) = self.voices.get(&voice) else {
            return 0.0;
        };
        v.paused
            .unwrap_or_else(|| match (self.skew_of(v.key), v.base) {
                (Some(now), Some(base)) => now - base,
                _ => 0.0,
            })
    }

    /// The output voice `voice` plays on.
    pub fn output_of(&self, voice: VoiceId) -> OutputKey {
        self.voices.get(&voice).map_or(0, |v| v.key)
    }

    /// Voices on output `key` among `voices`.
    pub fn on_output(&self, key: OutputKey, voices: Vec<VoiceId>) -> Vec<VoiceId> {
        voices
            .into_iter()
            .filter(|&v| self.output_of(v) == key)
            .collect()
    }

    /// Whether a voice may still play on output `key`.
    pub fn has_voices(&self, key: OutputKey) -> bool {
        self.voices.values().any(|v| v.key == key)
    }

    /// Forgets every voice of output `key` (its records were settled as ended).
    pub fn forget_output(&mut self, key: OutputKey) {
        self.voices.retain(|_, v| v.key != key);
    }

    /// Forgets voices `keep` says are gone.
    pub fn retain_voices(&mut self, mut keep: impl FnMut(VoiceId) -> bool) {
        self.voices.retain(|&v, _| keep(v));
    }

    /// Routes one batch of master-dated commands: each goes to the output its voice plays on
    /// (`slot_output`: the output of a patch slot, for a start), dated in that output's samples.
    /// Commands keep their order within each output.
    pub fn route(
        &mut self,
        commands: Vec<(SampleTime, CommandKind)>,
        slot_output: impl Fn(u16) -> Option<OutputKey>,
    ) -> Vec<(OutputKey, Vec<(SampleTime, CommandKind)>)> {
        let mut out: Vec<(OutputKey, Vec<(SampleTime, CommandKind)>)> = Vec::new();
        let master = self.rendered();
        for (at, kind) in commands {
            let key = match &kind {
                CommandKind::StartVoice(v) => {
                    let key = slot_output(v.patch).unwrap_or(0);
                    self.observe_skew(key);
                    let on = OnOutput {
                        key,
                        began: 0,
                        last: 0,
                        base: self.skew_of(key),
                        paused: None,
                    };
                    self.voices.insert(v.voice, on);
                    key
                }
                CommandKind::ResumeVoice { voice, new_id } => match self.voices.get(voice) {
                    Some(&entry) => {
                        // It goes on with the drift it had when it paused.
                        let had = self.drift(*voice);
                        let resumed = OnOutput {
                            base: self.skew_of(entry.key).map(|now| now - had),
                            paused: None,
                            ..entry
                        };
                        self.voices.insert(*new_id, resumed);
                        entry.key
                    }
                    None => 0,
                },
                CommandKind::PauseVoice { voice } => {
                    let had = self.drift(*voice);
                    if let Some(v) = self.voices.get_mut(voice) {
                        v.paused = Some(had);
                    }
                    self.output_of(*voice)
                }
                CommandKind::StopVoice { voice, .. }
                | CommandKind::Ramp { voice, .. }
                | CommandKind::RampSet { voice, .. }
                | CommandKind::MoveVoice { voice, .. }
                | CommandKind::Devamp { voice, .. }
                | CommandKind::SlipVoice { voice, .. }
                | CommandKind::EndAt { voice, .. } => self.output_of(*voice),
                CommandKind::ShapedRamp(r) => self.output_of(r.voice),
                CommandKind::SetPatchRouting { patch, .. }
                | CommandKind::SplitOutput { patch, .. }
                | CommandKind::ClearOutputs { patch }
                | CommandKind::SilenceOutputs {
                    patch: Some(patch), ..
                }
                | CommandKind::SnapPatch { patch } => slot_output(*patch).unwrap_or(0),
                CommandKind::SilenceOutputs { patch: None, .. } => 0,
                CommandKind::RampPatch(r) => slot_output(r.patch).unwrap_or(0),
                // A show's sweep goes to every output (`sweep_dates`), never through here.
                CommandKind::SetMaster { .. } | CommandKind::StopShow { .. } => 0,
            };
            let mut kind = kind;
            at_rate(&mut kind, self.rate, self.rate_of(key));
            let local = self.local_date(key, at, master);
            let local = match command_voice(&kind) {
                Some(voice) => {
                    let (date, late) = self.voice_date(key, voice, local, dating(&kind));
                    if let Some(frames) = fade_frames(&mut kind) {
                        *frames = frames.saturating_sub(late);
                    }
                    date
                }
                None => local,
            };
            match out.iter_mut().find(|(k, _)| *k == key) {
                Some((_, batch)) => batch.push((local, kind)),
                None => out.push((key, vec![(local, kind)])),
            }
        }
        out
    }

    /// Master-dated commands that are not a voice's (patch slots, the master), dated on output
    /// `key`.
    pub fn dated_on(
        &mut self,
        key: OutputKey,
        commands: Vec<(SampleTime, CommandKind)>,
    ) -> Vec<(SampleTime, CommandKind)> {
        let master = self.rendered();
        let (from, to) = (self.rate, self.rate_of(key));
        commands
            .into_iter()
            .map(|(at, mut kind)| {
                at_rate(&mut kind, from, to);
                (self.local_date(key, at, master), kind)
            })
            .collect()
    }

    /// Master date `at` on output `key`'s mixer, for a command that is no voice's.
    pub fn date_on(&mut self, key: OutputKey, at: SampleTime) -> SampleTime {
        let master = self.rendered();
        self.local_date(key, at, master)
    }

    /// The one rule for the date of a command of `voice`, asked for on local sample `at` of output
    /// `key`: never before the sample the voice starts on, or was last paused or resumed on. That
    /// may be up to a block ahead, sent already, and until then the mixer does not know the voice
    /// (or not as it will be): it would ignore the command, and the voice would play on. The
    /// second value is by how much the rule moved it: a fade is that much shorter, so it ends on
    /// the sample it was planned to, with those of the voices sounding beside it.
    fn voice_date(
        &mut self,
        key: OutputKey,
        voice: VoiceId,
        at: SampleTime,
        dating: Dating,
    ) -> (SampleTime, u64) {
        let Some(entry) = self.voices.get_mut(&voice) else {
            return (at, 0);
        };
        let mut date = at.max(entry.began);
        let late = date - at;
        match dating {
            Dating::Begins => entry.began = date,
            Dating::Ends => {}
            Dating::Changes if key != 0 => {
                date = date.max(entry.last);
                entry.last = date;
            }
            Dating::Changes => {}
        }
        if dating != Dating::Changes
            && let Some(latest) = self.latest.get_mut(key)
        {
            *latest = date.max(*latest);
        }
        (date, late)
    }

    /// The local sample a sweep of a whole show, asked for on `at` (on the primary while it is
    /// away: `floor`), is dated on each output: with the last start, pause, resume and stop sent
    /// there, at most a block ahead, so it finds every voice sent before it.
    pub fn sweep_dates(
        &self,
        at: SampleTime,
        floor: Option<SampleTime>,
    ) -> Vec<(OutputKey, SampleTime)> {
        let master = self.rendered();
        (self.latest.iter().enumerate())
            .map(|(key, latest)| {
                let at = floor.filter(|_| key == 0).map_or(at, |f| at.min(f));
                (key, self.local_date(key, at, master).max(*latest))
            })
            .collect()
    }

    /// Master sample `at` on output `key`. The primary's samples are the master's less the
    /// offset, exactly. Another device's are translated from the pair of counters read now;
    /// while that device is away, its commands are dated on the first sample it renders when it
    /// is back.
    fn local_date(&self, key: OutputKey, at: SampleTime, master: SampleTime) -> SampleTime {
        if key == 0 {
            if self.primary.is_up() {
                return at.saturating_sub(self.offset);
            }
            // Away: dated from the sample it renders first when it is back, as far after that
            // as the command is after the master clock now, not as far on as the master clock
            // has run on the wall clock meanwhile. While no device plays this is the same as
            // the offset (the clock stands on the primary's last sample).
            let rendered = self.primary.mixer.samples_rendered();
            let ahead = at.saturating_sub(master);
            return rendered.saturating_add(ahead);
        }
        let Some(output) = self.get(key) else {
            return at;
        };
        let local_rendered = output.mixer.samples_rendered();
        let ahead = i128::from(at) - i128::from(master);
        if output.is_up() {
            let shifted = i128::from(local_rendered)
                + rescale_signed(ahead, self.rate, output.mixer.sample_rate());
            u64::try_from(shifted.max(i128::from(local_rendered))).unwrap_or(local_rendered)
        } else {
            local_rendered
        }
    }

    /// Output `key`'s sample `at` as master time (the inverse of the commands' translation).
    pub fn master_date(&self, key: OutputKey, at: SampleTime) -> SampleTime {
        if key == 0 {
            return at.saturating_add(self.offset);
        }
        let Some(output) = self.get(key) else {
            return at;
        };
        let behind = i128::from(at) - i128::from(output.mixer.samples_rendered());
        let shifted = i128::from(self.rendered())
            + rescale_signed(behind, output.mixer.sample_rate(), self.rate);
        u64::try_from(shifted.max(0)).unwrap_or(0)
    }

    /// The events of output `key`'s mixer, dated in master time. A voice that finished is
    /// forgotten.
    pub fn poll_events(&mut self, key: OutputKey) -> Vec<Event> {
        let mut events = Vec::new();
        let Some(output) = self.get_mut(key) else {
            return events;
        };
        while let Some(e) = output.mixer.poll_event() {
            events.push(e);
        }
        let local = output.mixer.sample_rate();
        for e in &mut events {
            if let Some(at) = event_date(e) {
                *at = self.master_date(key, *at);
            }
            span_at_master(e, local, self.rate);
            // One whose effects ring on still takes commands there.
            if let Event::VoiceFinished { voice, .. } = e
                && !(self.get(key)).is_some_and(|o| o.mixer.is_ringing(*voice))
            {
                self.voices.remove(voice);
            }
        }
        events
    }

    /// A command to a voice's effects, made in master time, as the output its voice plays on
    /// takes it.
    pub fn route_effects(
        &mut self,
        at: SampleTime,
        mut command: EffectCommand,
    ) -> (OutputKey, SampleTime, EffectCommand) {
        let voice = command.voice();
        let key = self.output_of(voice);
        let dating = match command {
            EffectCommand::Release { .. } => Dating::Ends,
            _ => Dating::Changes,
        };
        let local = self.local_date(key, at, self.rendered());
        let (date, late) = self.voice_date(key, voice, local, dating);
        if let EffectCommand::Release { fade, .. } = &mut command
            && fade.frames > 0
        {
            let (from, to) = (self.rate, self.rate_of(key));
            let frames = openlab_audio::frames_at_rate(fade.frames, from, to).max(1);
            fade.frames = frames.saturating_sub(late);
        }
        (key, date, command)
    }

    /// Hands every output's held commands to its mixer.
    pub fn pump(&mut self) {
        for o in self.iter_mut() {
            o.mixer.pump();
        }
    }
}

/// `x` frames at rate `from` as frames at rate `to`, rounded half away from zero (a rate of 0
/// gives 0).
fn rescale_signed(x: i128, from: u32, to: u32) -> i128 {
    if from == to {
        return x;
    }
    if from == 0 {
        return 0;
    }
    let (from, to) = (i128::from(from), i128::from(to));
    let scaled = x.saturating_mul(to);
    let half = from / 2;
    if scaled >= 0 {
        (scaled + half) / from
    } else {
        (scaled - half) / from
    }
}

/// A command's frame counts (fades, trims), made in frames at rate `from` (the master clock's),
/// as frames at rate `to` (its device's). A fade that had any length keeps at least one frame,
/// so a ramp stays a ramp and a fading stop is not turned into a cut.
fn at_rate(kind: &mut CommandKind, from: u32, to: u32) {
    if from == to {
        return;
    }
    let frames = |n: u64| openlab_audio::frames_at_rate(n, from, to);
    let fade = |f: &mut openlab_audio::Fade| {
        if f.frames > 0 {
            f.frames = frames(f.frames).max(1);
        }
    };
    match kind {
        CommandKind::StartVoice(v) => {
            fade(&mut v.fade_in);
            fade(&mut v.fade_out);
            fade(&mut v.crossfade);
            v.envelope.in_before = frames(v.envelope.in_before);
            v.envelope.out_after = frames(v.envelope.out_after);
            v.skip_frames = frames(v.skip_frames);
            v.play_frames = v.play_frames.map(frames);
            v.effects_within = frames(v.effects_within);
        }
        CommandKind::StopVoice { fade: f, .. }
        | CommandKind::Ramp { fade: f, .. }
        | CommandKind::RampSet { fade: f, .. }
        | CommandKind::SilenceOutputs { fade: f, .. } => fade(f),
        CommandKind::ShapedRamp(r) => {
            if r.frames > 0 {
                r.frames = frames(r.frames).max(1);
            }
        }
        CommandKind::RampPatch(r) => {
            if r.frames > 0 {
                r.frames = frames(r.frames).max(1);
            }
        }
        CommandKind::SlipVoice { frames: f, .. } => {
            *f = i64::try_from(rescale_signed(i128::from(*f), from, to)).unwrap_or(*f);
        }
        CommandKind::SetPatchRouting { .. }
        | CommandKind::StopShow { .. }
        | CommandKind::SnapPatch { .. }
        | CommandKind::SplitOutput { .. }
        | CommandKind::ClearOutputs { .. }
        | CommandKind::MoveVoice { .. }
        | CommandKind::SetMaster { .. }
        | CommandKind::Devamp { .. }
        // Its frames are the voice's own table's, at the device's rate already.
        | CommandKind::EndAt { .. }
        | CommandKind::PauseVoice { .. }
        | CommandKind::ResumeVoice { .. } => {}
    }
}

fn dating(kind: &CommandKind) -> Dating {
    match kind {
        CommandKind::StartVoice(_)
        | CommandKind::PauseVoice { .. }
        | CommandKind::ResumeVoice { .. } => Dating::Begins,
        CommandKind::StopVoice { .. } => Dating::Ends,
        _ => Dating::Changes,
    }
}

/// How long a voice's stop or ramp takes.
fn fade_frames(kind: &mut CommandKind) -> Option<&mut u64> {
    match kind {
        CommandKind::StopVoice { fade, .. }
        | CommandKind::Ramp { fade, .. }
        | CommandKind::RampSet { fade, .. } => Some(&mut fade.frames),
        CommandKind::ShapedRamp(r) => Some(&mut r.frames),
        _ => None,
    }
}

pub(super) fn command_voice(kind: &CommandKind) -> Option<VoiceId> {
    match kind {
        CommandKind::StartVoice(v) => Some(v.voice),
        CommandKind::StopVoice { voice, .. }
        | CommandKind::Ramp { voice, .. }
        | CommandKind::RampSet { voice, .. }
        | CommandKind::MoveVoice { voice, .. }
        | CommandKind::Devamp { voice, .. }
        | CommandKind::SlipVoice { voice, .. }
        | CommandKind::EndAt { voice, .. }
        | CommandKind::PauseVoice { voice } => Some(*voice),
        CommandKind::ShapedRamp(r) => Some(r.voice),
        CommandKind::ResumeVoice { new_id, .. } => Some(*new_id),
        CommandKind::SetPatchRouting { .. }
        | CommandKind::RampPatch(_)
        | CommandKind::SnapPatch { .. }
        | CommandKind::SplitOutput { .. }
        | CommandKind::ClearOutputs { .. }
        | CommandKind::SilenceOutputs { .. }
        | CommandKind::StopShow { .. }
        | CommandKind::SetMaster { .. } => None,
    }
}

/// An event's count of frames, counted by a mixer at `local`, as master frames: what follows
/// it (a picture following its sound) is planned in master time.
fn span_at_master(e: &mut Event, local: u32, master: u32) {
    if let Event::UnderrunEnded { frames, .. } = e {
        let scaled = rescale_signed(i128::from(*frames), local, master);
        *frames = u64::try_from(scaled).unwrap_or(u64::MAX);
    }
}

/// The sample an event is dated on.
fn event_date(e: &mut Event) -> Option<&mut SampleTime> {
    match e {
        Event::VoiceFinished { at, .. }
        | Event::Underrun { at, .. }
        | Event::UnderrunEnded { at, .. }
        | Event::VoiceRejected { at, .. }
        | Event::PendingFull { at }
        | Event::LoopReached { at, .. }
        | Event::SliceEnded { at, .. }
        | Event::DevampScheduled { at, .. }
        | Event::DevampIgnored { at, .. }
        | Event::MoveEnded { at, .. }
        | Event::StageFaulted { at, .. } => Some(at),
    }
}

#[cfg(test)]
mod tests {
    use openlab_audio::{Curve, Fade, Mixer, MixerConfig, VoiceStart};

    use super::*;

    fn output(name: &str, rate: u32) -> Output {
        let (mixer, _) = Mixer::new(MixerConfig {
            sample_rate: rate,
            ..MixerConfig::default()
        })
        .unwrap();
        Output {
            name: name.into(),
            mixer,
            backend: Backend::Offline,
        }
    }

    fn start(voice: u64, patch: u16) -> CommandKind {
        let (_, rx) = rtrb::RingBuffer::new(4);
        let mut v = VoiceStart::new(VoiceId(voice), rx, 1, 1);
        v.patch = patch;
        v.fade_in = Fade::new(480, Curve::Linear);
        v.fade_out = Fade::new(1, Curve::Linear);
        v.crossfade = Fade::new(480, Curve::Linear);
        v.envelope.in_before = 4_800;
        v.envelope.out_after = 960;
        CommandKind::StartVoice(Box::new(v))
    }

    /// A voice on a device at another rate: its commands are dated `(at - master) × local /
    /// master` after that device's counter and their fades, and where its built-in fades lie,
    /// are as long in time there (a fade at least a frame, so it is never turned into a cut); the primary's are left alone; the
    /// device's events come back through the inverse.
    #[test]
    fn commands_for_a_device_at_another_rate_are_dated_and_timed_at_its_rate() {
        let mut o = Outputs::new(output("one", 48_000), 48_000);
        assert_eq!(o.add(output("two", 44_100)), Some(1));
        assert_eq!(o.rates(), &[48_000, 44_100]);
        let fade = |frames| Fade::new(frames, Curve::Linear);
        let routed = o.route(
            vec![
                (4_800, start(1, 1)),
                (
                    9_600,
                    CommandKind::StopVoice {
                        voice: VoiceId(1),
                        fade: fade(480),
                    },
                ),
                (
                    9_600,
                    CommandKind::Ramp {
                        voice: VoiceId(1),
                        target: openlab_audio::GainTarget::Master,
                        gain: 0.5,
                        fade: fade(1),
                    },
                ),
                (4_800, start(2, 0)),
            ],
            |patch| Some(OutputKey::from(patch)),
        );
        let (one, two) = (&routed[1], &routed[0]);
        assert_eq!(two.0, 1);
        let dates: Vec<SampleTime> = two.1.iter().map(|(at, _)| *at).collect();
        assert_eq!(dates, vec![4_410, 8_820, 8_820]);
        let CommandKind::StartVoice(v) = &two.1[0].1 else {
            panic!()
        };
        assert_eq!((v.fade_in.frames, v.fade_out.frames), (441, 1));
        // The hand-over and where the built-in fades lie, as long in time there too.
        let env = &v.envelope;
        assert_eq!(
            (v.crossfade.frames, env.in_before, env.out_after),
            (441, 4_410, 882)
        );
        assert!(matches!(two.1[1].1, CommandKind::StopVoice { fade, .. } if fade.frames == 441));
        assert!(matches!(two.1[2].1, CommandKind::Ramp { fade, .. } if fade.frames == 1));
        // The primary's: as sent.
        assert_eq!(one.0, 0);
        let CommandKind::StartVoice(v) = &one.1[0].1 else {
            panic!()
        };
        assert_eq!((one.1[0].0, v.fade_in.frames), (4_800, 480));
        let env = &v.envelope;
        assert_eq!(
            (v.crossfade.frames, env.in_before, env.out_after),
            (480, 4_800, 960)
        );
        assert_eq!(o.output_of(VoiceId(1)), 1);
        // The inverse: the device's sample 4 410 is master sample 4 800.
        assert_eq!(o.master_date(1, 4_410), 4_800);
        assert_eq!(o.master_date(1, 0), 0);
    }

    /// Nothing for a voice is dated before its start, its pause or its resume, on any device: a
    /// stop, a ramp and a release asked for earlier move there, their fades ending where they were
    /// to end; a resume waits for its pause. No stop waits for a ramp dated later.
    #[test]
    fn no_command_of_a_voice_is_dated_before_its_start_pause_or_resume() {
        for patch in [0, 1] {
            let mut o = Outputs::new(output("one", 48_000), 48_000);
            o.add(output("two", 48_000));
            let id = VoiceId(1);
            let stop = |voice, frames| CommandKind::StopVoice {
                voice,
                fade: Fade::new(frames, Curve::Linear),
            };
            let mut dates = |commands| {
                let routed = o.route(commands, |patch| Some(OutputKey::from(patch)));
                assert_eq!(routed.len(), 1);
                (routed[0].1.iter())
                    .map(|(at, kind)| match kind {
                        CommandKind::StopVoice { fade, .. } | CommandKind::Ramp { fade, .. } => {
                            (*at, fade.frames)
                        }
                        _ => (*at, 0),
                    })
                    .collect::<Vec<_>>()
            };
            let ramp = |frames| CommandKind::Ramp {
                voice: id,
                target: openlab_audio::GainTarget::Master,
                gain: 0.5,
                fade: Fade::new(frames, Curve::Linear),
            };
            assert_eq!(
                dates(vec![
                    (2_400, start(1, patch)),
                    (2_368, stop(id, 0)),
                    (2_368, stop(id, 100)),
                    (2_368, stop(id, 20)),
                    (2_368, ramp(100)),
                    (2_600, ramp(100)),
                    (2_500, stop(id, 0)),
                ]),
                [
                    (2_400, 0),
                    (2_400, 0),
                    (2_400, 68),
                    (2_400, 0),
                    (2_400, 68),
                    (2_600, 100),
                    (2_500, 0)
                ],
                "output {patch}"
            );
            let new_id = VoiceId(2);
            assert_eq!(
                dates(vec![
                    (2_700, CommandKind::PauseVoice { voice: id }),
                    (2_650, CommandKind::ResumeVoice { voice: id, new_id }),
                    (2_650, stop(new_id, 0)),
                ]),
                [(2_700, 0); 3],
                "output {patch}"
            );
            let fade = Fade::NONE;
            let (key, at, _) = o.route_effects(
                2_650,
                EffectCommand::Release {
                    voice: new_id,
                    fade,
                },
            );
            assert_eq!((key, at), (OutputKey::from(patch), 2_700));
            assert_eq!(o.sweep_dates(2_650, None)[key], (key, 2_700));
        }
    }

    /// What a voice on a device at another rate missed is told in master frames, as its date
    /// is: the picture put back by it is planned in master time.
    #[test]
    fn an_underruns_length_on_a_device_at_another_rate_is_in_master_frames() {
        let mut e = Event::UnderrunEnded {
            voice: VoiceId(1),
            at: 0,
            frames: 4_410,
        };
        span_at_master(&mut e, 44_100, 48_000);
        assert!(matches!(e, Event::UnderrunEnded { frames: 4_800, .. }));
        span_at_master(&mut e, 48_000, 48_000);
        assert!(matches!(e, Event::UnderrunEnded { frames: 4_800, .. }));
        let mut other = Event::PendingFull { at: 7 };
        span_at_master(&mut other, 44_100, 48_000);
        assert!(matches!(other, Event::PendingFull { at: 7 }));
    }

    /// An output whose mixer the test renders, to move its counter.
    fn rendered_output(name: &str, rate: u32) -> (Output, Mixer) {
        let (controller, mixer) = Mixer::new(MixerConfig {
            sample_rate: rate,
            ..MixerConfig::default()
        })
        .unwrap();
        let output = Output {
            name: name.into(),
            mixer: controller,
            backend: Backend::Offline,
        };
        (output, mixer)
    }

    fn render(mixer: &mut Mixer, frames: usize) {
        let mut out = vec![0.0; frames * mixer.output_channels()];
        mixer.process(&mut out, frames);
    }

    /// A voice on a second device whose clock runs fast (1000 ppm here) tells its drift: as much
    /// as that device has rendered past the master clock since the voice started, to within the
    /// smoothing; a pause holds it while the clocks drift on, and the resumed voice goes on
    /// from there under its new id. A voice on the primary, whose clock the master is, has none.
    #[test]
    fn a_voice_on_a_drifting_device_tells_its_drift_and_a_pause_holds_it() {
        let (one, mut primary) = rendered_output("one", 8_000);
        let (two, mut other) = rendered_output("two", 8_000);
        let mut o = Outputs::new(one, 8_000);
        o.add(two);
        // A second's blocks: the other device renders 8 more frames in them.
        let mut second = |o: &mut Outputs| {
            for block in 0..100 {
                render(&mut primary, 80);
                render(&mut other, if block % 12 == 0 { 81 } else { 80 });
                o.follow_clock();
            }
        };
        second(&mut o);
        let routed = o.route(vec![(0, start(1, 1)), (0, start(2, 0))], |patch| {
            Some(OutputKey::from(patch))
        });
        assert_eq!(routed.len(), 2);
        for _ in 0..20 {
            second(&mut o);
        }
        // 20 s at 9 frames a second, less what the smoothing has not caught up yet (at most its
        // 2 s of drift).
        let drift = o.drift(VoiceId(1));
        assert!((160.0..181.0).contains(&drift), "{drift}");
        assert_eq!(o.drift(VoiceId(2)), 0.0);
        o.route(
            vec![(0, CommandKind::PauseVoice { voice: VoiceId(1) })],
            |_| None,
        );
        let held = o.drift(VoiceId(1));
        for _ in 0..10 {
            second(&mut o);
        }
        assert_eq!(o.drift(VoiceId(1)), held, "held while paused");
        let resume = CommandKind::ResumeVoice {
            voice: VoiceId(1),
            new_id: VoiceId(3),
        };
        o.route(vec![(0, resume)], |_| None);
        assert!((o.drift(VoiceId(3)) - held).abs() < 1e-6);
        for _ in 0..10 {
            second(&mut o);
        }
        // The smoothing has caught up with the steady drift: 10 s more, 90 frames.
        let on = o.drift(VoiceId(3)) - held;
        assert!((85.0..95.0).contains(&on), "{on}");
    }

    /// A device's skew follows its clock from pairs of counter readings: a slow one goes
    /// negative, a first reading is taken as it is, the first after a gap jumps (and says by how
    /// much), and readings without the master clock moving (or with a rate of 0) change nothing.
    #[test]
    fn a_skew_follows_a_slow_device_and_ignores_readings_that_say_nothing() {
        let mut skew = None;
        let first = Skew::observe(&mut skew, 1_000, 900, 8_000, 8_000);
        assert_eq!(
            (first, skew.map(|s| s.frames)),
            (Reading::First, Some(-100.0))
        );
        Skew::observe(&mut skew, 1_000, 0, 8_000, 8_000);
        Skew::observe(&mut skew, 2_000, 0, 8_000, 0);
        assert_eq!(skew.map(|s| s.frames), Some(-100.0));
        // Away for 1 000 master frames: its counter stood.
        if let Some(s) = skew.as_mut() {
            s.gap = true;
        }
        let back = Skew::observe(&mut skew, 2_000, 900, 8_000, 8_000);
        assert_eq!(
            (back, skew.map(|s| s.frames)),
            (Reading::Jumped(-1_000.0), Some(-1_100.0))
        );
        // A device rendering 0.9 of the master's frames, at 44.1 kHz against 48.
        let mut master = 1_000;
        for _ in 0..1_000 {
            master += 4_800;
            let local = (master as f64 * 0.9 * 44_100.0 / 48_000.0) as u64;
            Skew::observe(&mut skew, master, local, 48_000, 44_100);
        }
        let frames = skew.unwrap().frames;
        let reading = 0.9 * master as f64 - master as f64;
        // Behind the reading by the smoothing's lag (10% of 0.1 s per 0.1 s, over 2 s).
        assert!(
            frames < 0.0 && (frames - reading) > 0.0,
            "{frames} {reading}"
        );
        assert!((frames - reading) < 2.0 * 4_800.0 * 0.1 * 20.0, "{frames}");
    }

    #[test]
    fn signed_rescaling_rounds_half_away_from_zero() {
        assert_eq!(rescale_signed(3, 2, 3), 5);
        assert_eq!(rescale_signed(-3, 2, 3), -5);
        assert_eq!(rescale_signed(-1, 48_000, 44_100), -1);
        assert_eq!(rescale_signed(7, 0, 44_100), 0);
        assert_eq!(rescale_signed(i128::MAX, 1, 2), i128::MAX);
    }
}
