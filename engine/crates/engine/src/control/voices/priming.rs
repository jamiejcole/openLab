// SPDX-License-Identifier: GPL-3.0-or-later

use openlab_audio::Gliding;

use super::*;

impl Voices {
    /// The probe of `key` answered: starts the voices that waited for it.
    pub fn media_ready(&mut self, key: &str, env: &mut Env<'_>, fx: &mut Effects) {
        let waiting: Vec<VoiceId> = self
            .recs
            .iter()
            .filter(|(_, r)| {
                matches!(r.phase, Phase::Waiting { prepared: None, .. })
                    && cue_media(env.ws, r.cue).as_deref() == Some(key)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in waiting {
            let Some(r) = self.recs.get(&id) else {
                continue;
            };
            let (cue, run, from, started) = (
                r.cue,
                r.run,
                r.plan_of(),
                matches!(r.phase, Phase::Waiting { start: Some(_), .. }),
            );
            if started {
                self.try_start(id, env, fx);
                continue;
            }
            let reads = Reads {
                kept: None,
                ..r.reads()
            };
            match self.prepare(cue, from, &reads, env, fx) {
                Ok(made) => {
                    if let Some(r) = self.recs.get_mut(&id)
                        && let Phase::Waiting { prepared, .. } = &mut r.phase
                    {
                        *prepared = Some(made.ready);
                        r.shown = made.shown;
                        // The file read now, which a relink since the record was made may
                        // have changed: a failure probes this one.
                        r.media = cue_media(env.ws, cue);
                    }
                }
                Err(PrepError::Pending | PrepError::Empty) => {}
                Err(PrepError::Failed) => {
                    self.remove(id);
                    fx.feedback.push(Input::ActionFailed {
                        cue,
                        run,
                        reason: BrokenReason::StreamFailed,
                    });
                }
            }
        }
    }

    /// Prepares the stream of `cue` from `from` (no I/O: the disk worker opens the file), at
    /// the rate of its patch's device: planned in frames of the master clock, the table is
    /// rescaled to that rate for the stream and the voice. It reads file `reads.own` if given (a
    /// move or a seek goes on in the file its voice plays, whatever the cue names now), else
    /// the cue's; planned from `reads.kept` if given (the plan that file has played with since the
    /// cue was relinked), else from the cue's trims and slices; at speed `reads.speed` if
    /// given (the one its run started at), else the plan's.
    pub(super) fn prepare(
        &self,
        cue: CueId,
        from: StartAt,
        reads: &Reads,
        env: &mut Env<'_>,
        fx: &mut Effects,
    ) -> Result<Made, PrepError> {
        let Some(c) = super::cue_of(env, cue) else {
            return Err(PrepError::Failed);
        };
        let (ready, source) = match reads.own.as_deref().and_then(Source::open) {
            Some(found) => found,
            None => cue_file(c, reads.outlet, env)?,
        };
        let mut spec = match &reads.kept {
            Some(p) => p.spec(),
            None => plan_spec(&c.kind).ok_or(PrepError::Failed)?,
        };
        if let Some(speed) = reads.speed {
            spec.speed = speed;
        }
        let speed = spec.speed;
        let info = &ready.probed.info;
        let master = env.rate.get();
        let mut planned_at = master;
        // A table handed in was planned elsewhere: its record knows from what.
        let from_cue = !matches!(from, StartAt::Table(..));
        let planned = match from {
            StartAt::Offset(offset) => {
                cue_slices(&spec, info, env.rate, offset).map(|s| (s, offset))
            }
            StartAt::File(frame) => {
                cue_slices_from(&spec, info, env.rate, speed.played_frame(frame))
            }
            StartAt::Table(table, rate) => {
                planned_at = rate;
                Ok((table, 0))
            }
        };
        let (slices, shown) = match planned {
            Ok(s) => s,
            Err(e) => {
                fx.notices.push((
                    "bad_plan",
                    format!("the cue's slices cannot be played: {e}"),
                    Some(cue),
                ));
                return Err(PrepError::Failed);
            }
        };
        if slices.is_empty() {
            return Err(PrepError::Empty);
        }
        let rate = rate_for(env, cue, reads.outlet);
        // The table the voice plays, at its device's rate; the core's length is that table's.
        let slices =
            openlab_audio::rescale(&slices, planned_at, rate, info.frames_at_speed(rate, speed));
        let total = total_frames(&slices).map(|t| Scale::new(master, rate).master(t));
        let scale = Scale::new(master, rate);
        let total = match &reads.line {
            None => total,
            Some(l) => total_frames(&slices).map(|t| scale.master(rate::clock(Some(l), t, rate))),
        };
        let table = slices.clone();
        let own = Source::of(&ready, &source);
        let req = StreamRequest {
            media: source,
            info: ready.probed.info,
            seeking: ready.probed.seeking.clone(),
            speed,
            slices,
        };
        let gliding =
            (reads.line.as_ref()).map(|line| gliding(line, reads.fades.as_ref(), &table, scale));
        let holder = if self.auditions {
            StreamFor::Guest
        } else {
            StreamFor::Show
        };
        let stream = env.streamer.prepare_for(holder, req, gliding, rate);
        match stream {
            Ok(stream) => Ok(Made {
                ready: Box::new(Ready {
                    stream,
                    table,
                    total,
                    scale,
                    speed,
                    planned: from_cue.then(|| Box::new(Planned::of(&spec, ready.probed.info))),
                    source: own,
                }),
                shown,
            }),
            Err(e) => {
                fx.notices.push((
                    "stream_failed",
                    format!("the cue's audio could not be streamed: {e}"),
                    Some(cue),
                ));
                Err(PrepError::Failed)
            }
        }
    }

    /// A primed stream for a start from the top of `cue`, if one is ready and still matches
    /// (the rate of its patch's device included).
    pub(super) fn take_prime(
        &mut self,
        cue: CueId,
        offset: u64,
        env: &Env<'_>,
    ) -> Option<Box<Ready>> {
        let usable = offset == 0
            && self.primes.get(&cue).is_some_and(|p| {
                sig_of(env, cue).as_ref() == Some(&p.sig)
                    && p.ready.scale.local_rate() == rate_for(env, cue, AuditionOutput::Unchanged)
            });
        let prime = self.primes.remove(&cue)?;
        if usable {
            self.prime_hits = self.prime_hits.saturating_add(1);
        }
        usable.then_some(prime.ready)
    }

    /// Whether `cue`'s primed stream is open and filled, and [`Self::take_prime`] would take it.
    pub fn prime_open(&self, cue: CueId, env: &Env<'_>) -> bool {
        self.primes.get(&cue).is_some_and(|p| {
            p.ready.stream.handle.is_primed()
                && sig_of(env, cue).as_ref() == Some(&p.sig)
                && p.ready.scale.local_rate() == rate_for(env, cue, AuditionOutput::Unchanged)
        })
    }

    /// Which file `cue`'s primed stream has open, if it is known and [`Self::take_prime`] would
    /// take it.
    pub fn primed_file(&self, cue: CueId, env: &Env<'_>) -> Option<FileId> {
        let p = self.primes.get(&cue)?;
        let usable = sig_of(env, cue).as_ref() == Some(&p.sig)
            && p.ready.scale.local_rate() == rate_for(env, cue, AuditionOutput::Unchanged);
        usable.then(|| p.ready.file_open())?
    }

    /// Lets go of `cue`'s primed stream.
    pub fn drop_prime(&mut self, cue: CueId) {
        self.primes.remove(&cue);
    }

    /// Loads run `run` of `cue` from the top on its primed stream, if one is ready and still
    /// matches (as a start would take it): a Video cue's sound, loaded while its picture opens,
    /// keeps the prime a priming pass would otherwise let go once the cue runs. `false` (and
    /// nothing loaded) when there is none.
    pub fn load_primed(&mut self, cue: CueId, run: RunId, env: &mut Env<'_>) -> bool {
        let Some(ready) = self.take_prime(cue, 0, env) else {
            return false;
        };
        self.release(run);
        let id = env.ids.next(env.doc);
        let rack = self.spares.remove(&cue);
        self.insert(
            id,
            VoiceRec {
                phase: Phase::Waiting {
                    prepared: Some(ready),
                    start: None,
                    paused: false,
                    queue: Vec::new(),
                },
                offset: 0,
                shown: 0,
                media: cue_media(env.ws, cue),
                rack,
                ..rec(cue, run, false)
            },
        );
        true
    }

    /// Keeps exactly `wanted` primed (in order, most urgent first, at most `max`): new ones are
    /// prepared, at most `burst` of them; ones no longer wanted or out of date are released.
    /// While a Video cue's file is probed again after a change, its prime stays if it is open (it
    /// plays the file before, as its picture's prime shows it) and none is made. Returns whether
    /// the burst limit left some unmade.
    pub fn prime(&mut self, wanted: &[CueId], max: usize, burst: usize, env: &mut Env<'_>) -> bool {
        let wanted: Vec<CueId> = wanted.iter().copied().take(max).collect();
        let mut made = 0;
        let mut cut = false;
        self.primes.retain(|cue, p| {
            wanted.contains(cue)
                && sig_of(env, *cue).as_ref() == Some(&p.sig)
                && p.ready.scale.local_rate() == rate_for(env, *cue, AuditionOutput::Unchanged)
                && (p.ready.stream.handle.is_primed() || !movie_changing(env, *cue))
        });
        for &cue in &wanted {
            if self.primes.contains_key(&cue)
                || self.by_run.values().any(|id| {
                    self.recs
                        .get(id)
                        .is_some_and(|r| r.cue == cue && !r.preview)
                })
            {
                continue;
            }
            let Some(sig) = sig_of(env, cue) else {
                continue;
            };
            if movie_changing(env, cue) {
                continue;
            }
            if made >= burst {
                cut = true;
                break;
            }
            // A prime that cannot be made now (probe pending or failed) is tried again later.
            let mut quiet = Effects::default();
            if let Ok(Made { ready, .. }) =
                self.prepare(cue, StartAt::Offset(0), &Reads::default(), env, &mut quiet)
            {
                made += 1;
                self.primes.insert(cue, Prime { ready, sig });
            }
        }
        cut
    }

    /// Checks the streams of live voices for failures: each failed run is reported once, a
    /// playing voice's where it ends (`finished`), and its file probed again. A started voice
    /// whose stream is still not primed `limit` samples after its start (an open hung on a
    /// dead volume) is stopped now; its cue breaks when the mixer reports the end.
    pub fn poll_streams(&mut self, now: SampleTime, limit: SampleTime, fx: &mut Effects) {
        for (&id, r) in &mut self.recs {
            if r.stream_failed || !matches!(r.phase, Phase::Playing) || r.paused_at.is_some() {
                continue;
            }
            // Paused time does not count: the voice is silent then anyway.
            let due = r
                .start_at
                .saturating_add(r.paused_frames)
                .saturating_add(limit);
            let late = now >= due
                && r.stream
                    .as_ref()
                    .is_some_and(|h| !h.is_primed() && h.error().is_none());
            if !late {
                continue;
            }
            r.stream_failed = true;
            let at = now.max(r.start_at).max(r.resumed_at.unwrap_or(0));
            // A resume still on its way: the mixer may know the voice by its old id.
            for voice in std::iter::once(id).chain(r.prev_id) {
                let fade = Fade::NONE;
                fx.commands
                    .push((at, CommandKind::StopVoice { voice, fade }));
            }
            fx.notices.push((
                "stream_timeout",
                "a cue's audio file did not open in time (is its disk or network share \
                 responding?); the cue was stopped"
                    .to_owned(),
                Some(r.cue),
            ));
        }
        for r in self.recs.values_mut() {
            if r.stream_failed {
                continue;
            }
            // A playing voice's stream that fails only has its file probed again here: the
            // stream stops reading ahead of the voice, which plays out what was read and then
            // ends, and its run fails at that end (`finished`). So a cue plays on to the data
            // that could not be read instead of breaking as far before it as the stream reads
            // ahead. A movie's sound reads its picture's data too, in time order, so it meets
            // damage to the picture as early.
            if matches!(r.phase, Phase::Playing)
                && !r.stream_probed
                && r.stream.as_ref().is_some_and(|h| h.error().is_some())
            {
                r.stream_probed = true;
                fx.reprobe.extend(r.media.clone());
            }
            let failed = match &r.phase {
                Phase::Waiting {
                    prepared: Some(p), ..
                } if !r.reads_kept() => p.stream.handle.error().is_some(),
                _ => false,
            };
            if failed {
                r.stream_failed = true;
                fx.notices.extend(r.movie_lost());
                fx.feedback.push(r.failure(BrokenReason::StreamFailed));
                if let Some(m) = r.media.clone() {
                    fx.reprobe.push(m);
                }
            }
        }
        // A prime whose stream failed is useless; the next priming pass makes it again.
        self.primes
            .retain(|_, p| p.ready.stream.handle.error().is_none());
    }
}

/// Whether `cue` is a Video cue whose file was found changed and is being probed again.
fn movie_changing(env: &Env<'_>, cue: CueId) -> bool {
    matches!(cue_of(env, cue).map(|c| &c.kind),
        Some(CueKind::Video { media: Some(m), .. }) if env.media.picture_changing(m.as_str()))
}

/// How a stream of `table` glides along `line`, with its run's built-in `fades` as the mixer
/// would make them.
fn gliding(line: &RateLine, fades: Option<&Fades>, table: &[Slice], scale: Scale) -> Gliding {
    let fade = |f: Fade| Fade::new(scale.local(f.frames), f.curve);
    let none = Gliding {
        line: line.clone(),
        fade_in: Fade::NONE,
        fade_out: Fade::NONE,
        envelope: FadeEnvelope::default(),
    };
    let Some(f) = fades else { return none };
    let first = table.first().map_or(0, |s| scale.master(s.start));
    Gliding {
        fade_in: fade(f.fade_in),
        fade_out: fade(f.fade_out),
        envelope: FadeEnvelope {
            in_before: scale.local(first.saturating_sub(f.in_from)),
            out_after: scale.local(f.envelope.out_after),
            ..f.envelope
        },
        ..none
    }
}

/// The length a Mic cue with no duration is planned for: longer than any show (it runs until
/// stopped, its plan looping).
const LIVE_FRAMES: u64 = 1 << 40;

/// The file `c` names now, to make the stream of its voice on `outlet` from: its probe and what
/// to read.
pub(super) fn cue_file(
    c: &Cue,
    outlet: AuditionOutput<PatchId>,
    env: &Env<'_>,
) -> Result<(Arc<media::Ready>, Media), PrepError> {
    match &c.kind {
        CueKind::Audio {
            media: Some(media), ..
        } => {
            let key = media.as_str();
            match env.media.get(key) {
                None | Some(Probe::Pending) => return Err(PrepError::Pending),
                // A file probed as a picture (a Video cue uses it too) has no audio plan here.
                Some(Probe::Failed | Probe::Picture(_)) => return Err(PrepError::Failed),
                Some(Probe::Ready(_)) => {}
            }
            env.media.media(key).ok_or(PrepError::Pending)
        }
        // A Video cue's sound: the audio track it chose of its movie.
        CueKind::Video {
            media: Some(media),
            sound,
            ..
        } => {
            let key = media.as_str();
            match env.media.get(key) {
                None | Some(Probe::Pending) => return Err(PrepError::Pending),
                Some(Probe::Failed | Probe::Ready(_)) => return Err(PrepError::Failed),
                Some(Probe::Picture(_)) => {}
            }
            (env.media.sound(key, sound.audio_track)).ok_or(PrepError::Failed)
        }
        // A Timecode cue's LTC, made at its device's rate: no file to wait for.
        CueKind::Timecode {
            rate,
            start_frame,
            end_frame,
            ..
        } => {
            let spec = openlab_audio::LtcSpec {
                rate: *rate,
                start_frame: *start_frame,
                end_frame: *end_frame,
                sample_rate: super::rate_for(env, c.id, outlet),
            };
            let probed = openlab_audio::Probed {
                info: spec.info(),
                codec: None,
                warnings: Vec::new(),
                seeking: openlab_audio::Seeking::Direct,
            };
            let media = Media::Timecode(spec);
            Ok((
                Arc::new(media::Ready {
                    path: std::path::PathBuf::new(),
                    probed,
                }),
                media,
            ))
        }
        // A Mic cue's input: a tap of its channels on its input patch's open device.
        CueKind::Mic {
            input_patch: Some(input),
            channels,
            first_channel,
            duration,
            ..
        } => {
            let patch = env.ws.input_patches.iter().find(|p| p.id == *input);
            let (_, open) = patch
                .and_then(|p| env.inputs.get(&p.device))
                .ok_or(PrepError::Failed)?;
            // Its tap resamples the input to its output device's rate (QLab 5 manual p. 187:
            // input and output devices may differ).
            let rate = super::rate_for(env, c.id, outlet);
            let highest = u32::from(first_channel.saturating_sub(1)) + u32::from(*channels);
            if *channels == 0 || highest > u32::from(open.channels) {
                return Err(PrepError::Failed);
            }
            let frames = if *duration > 0.0 {
                let at = std::num::NonZeroU32::new(rate).unwrap_or(env.rate);
                openlab_core::seconds_to_samples(*duration, at).max(1)
            } else {
                LIVE_FRAMES
            };
            let probed = openlab_audio::Probed {
                info: openlab_audio::MediaInfo {
                    channels: *channels,
                    sample_rate: rate,
                    frames,
                    duration: std::time::Duration::from_secs_f64(
                        frames as f64 / f64::from(rate.max(1)),
                    ),
                },
                codec: None,
                warnings: Vec::new(),
                seeking: openlab_audio::Seeking::Direct,
            };
            let media = Media::Live(openlab_audio::LiveSpec {
                taps: open.taps.clone(),
                first: first_channel.saturating_sub(1),
                channels: *channels,
                ratio: f64::from(rate) / f64::from(open.rate.max(1)),
            });
            Ok((
                Arc::new(media::Ready {
                    path: std::path::PathBuf::new(),
                    probed,
                }),
                media,
            ))
        }
        _ => Err(PrepError::Failed),
    }
}
