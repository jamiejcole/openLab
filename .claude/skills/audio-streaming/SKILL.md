---
name: audio-streaming
description: "Load when changing or reviewing media decoding, the probe function, preload, disk streaming, resampling, loop cache, slices, loops, devamp or the waveform overview in engine/crates/audio (decode.rs, pcm.rs, stream.rs, plan.rs, resample.rs, waveform.rs) or damaged-file handling."
---

# Decoding, disk streaming, slices, loops and waveform (`openlab-audio`)

Everything here runs on disk, opener or I/O threads, never on the audio thread. The mixer side of a voice (rings, underrun, rejection, pause) is skill `audio-mixer`. The engine's use (priming policy, start limits, media catalog, stalled volumes) is skills `engine-control` and `media-files`.

## Must not break
- Decode, probe, preload and waveform never run on the audio or control thread.
- A damaged, truncated or hostile file never crashes, hangs or allocates by a size the file declares. A panic inside symphonia is contained (`decode::contain`): the cue breaks `Corrupt("decoder failed")` and the worker lives on.
- A damaged file plays: missing frames are silence of their length, so every later position, seek, loop and slice stays exact. Silence is played only for damage that is also reported; a file that ends early is `Truncated`, never padded.
- Seeking yields exactly the frames a decode from the start yields (AAC noise substitution is the one tolerance).
- A hung open (dead network share, stalled USB disk) never starves a stream that is already open, never takes the last opener, and never blocks the caller.
- A FIFO, socket, device or folder at a media path is refused at once (`NotAFile`), never opened for a blocking read.
- A stream's error is published before its ring producer is dropped: a voice ends (`EndOfStream`) as soon as the producer is gone and the ring empty, and control must never see that end without the error readable (it would take it for a clean end: no broken cue, no new probe). The failed task writes nothing after its step failed, so the voice still plays out what was written.
- Until that drop the voice waits for more (an underrun), so `wait_fed` returns the error only once the worker has let go (`Status::released`): the offline driver never renders that gap as underrun blocks that end the cue late.
- The voice and the disk worker agree exactly on the slice table, loop boundaries, and whether a loop exit is used.
- No sample reaching the mixer is non-finite or beyond +-16.0.
- Memory is bounded per stream and engine-wide, allocated fallibly on the worker, and over-budget degrades (seek, refuse) rather than aborts.

## Decoding (AUD-04)
- `decode.rs` wraps symphonia 0.6. Formats: WAV and AIFF PCM, FLAC, ALAC (M4A), MP3, AAC (M4A), Ogg Vorbis (optional). 1 to 64 channels and 8000 to 384000 Hz; anything else is `Unsupported`.
- The 8000 Hz floor exists because rubato sizes its FFT chunk from the rate ratio: a 1 Hz file at 48 kHz asked for a 49-million-frame chunk (out-of-memory found by the decode fuzz target). `Pipeline::new` refuses resampling outside the same range.
- WAV/AIFF with 9 to 64 channels is read by the in-house `PcmSource`, because symphonia refuses most layouts that wide (details in `references/decode-details.md`).
- `probe(path)` / `probe_media(media)` return `Probed { info: MediaInfo { channels, sample_rate, frames, duration }, warnings }`.
- `frames` is exact on the playback timeline: a PCM header's length is verified by decoding the tail; every compressed file is decoded once in full and counted. That full decode also finds all damage, so it is known at cue load, not during the show.
- Samples are made safe: a non-finite sample (NaN, inf; possible in float files) becomes 0.0 and the rest clamp to +-16.0 (+24 dBFS, the mixer's gain ceiling), so one bad sample cannot poison a mix bus or the resampler.
- Typed errors (`MediaError`): `NotFound`, `NotAFile`, `Io`, `Unsupported`, `Corrupt`, `Truncated { expected, actual }` (a stream's file became shorter than its probe), `Changed` (no longer matches its probe), `BadSlices`, `TooManyStreams`, `Worker`, `TooLarge`.
- Every media open, probe, preload, waveform and disk stream goes through `open_regular` (`regular_file.rs`, shared with the engine's show-file reads). It opens non-blocking on Unix (Windows never waits) and checks the type on the opened handle, so a FIFO cannot hang a worker.
- A movie's sound: `Media::Track(MovieTrack { path, track, fit, kept })` is sound track `track` (from 0, file order) of an MP4 or QuickTime file, found by its `hdlr` type in a bounded box scan (`mp4_priming.rs` `scan_movie`), so a track in a codec symphonia does not know fails (`Unsupported`) instead of being skipped.
  - A QuickTime file with no `ftyp` box (old files start with `moov`, `mdat`, `wide` or `free`) is read through `OldMovie`, a source that supplies the box after the file's last byte (symphonia's MP4 reader refuses a file without one; no offset in the file changes), and its reader is made directly (`open_format`), not by the format probe, which looks for `ftyp` at the start.
  - `kept` (`KeptFile`, `kept_file.rs`) holds the file the first stream opened. Clones of the `MovieTrack` read that handle with positional reads, whatever is at the path since (a rename over it, a delete), so a voice's later streams stay in the file its picture shows. `must_be` makes the first stream refuse (`Changed`) any file but the picture's.
    - Written over in its place, it is read as it is when the stream opens, tables afresh. `open_pipeline` refuses other channels or another rate (`Changed`); held but not opening, or cut short (`cut_short`), the file at the path is tried once, and held from then on if it opens (`take_over`). The last user's handle is closed on the thread `openlab-close`, never on the control thread.
  - `probe_movie(path)` probes each (at most `MAX_MOVIE_SOUND_TRACKS`) and gives its sample format's four-character code.
  - With a `Fit { real, frames }` the track reads as exactly `frames` frames (silence after its own end, or cut), so it can follow its movie's plan; seeks, loops and the stream's length checks see only the fitted timeline. A track that ends before its probed length is never padded over: the stream fails as for any file cut short.
- `preload(media)` decodes a whole file into memory (`Preloaded`, AUD-05) at the file's rate. Budget `DEFAULT_PRELOAD_BUDGET` (512 MiB); `preload_within(media, max_bytes)` sets another. The declared length is checked before decoding and the decoded length while decoding (a small compressed file can expand far beyond what it declares). Over budget or an allocation the system refuses is `TooLarge { bytes, limit }`. The engine decides whether the cue then streams or is reported.

## Damaged files play, with warnings
`MediaWarning { kind, at, frames }`: positions are frames at the file's rate on the playback timeline; each warning once, at most 256 per file.

| Kind | Meaning |
|---|---|
| `Missing` | frames the container skipped (CRC failure, lost Ogg page, splice) or a packet that did not decode. Played as silence of their length. Damage in the first packets makes silence from position 0 |
| `Repeated` | frames repeating positions already played; dropped |
| `Truncated` | file has `frames` fewer than its header declares; plays to its real end at `at`. For lossy formats the missing frames may lie anywhere |
| `Unreadable` | container keeps failing (16 errors in a row) or timestamps jump by more than a minute; plays to `at` |
| `PrimingIgnored` | AAC-in-MP4 gapless info unusable; plays as decoded, starting with the encoder's priming |
| `SlowSeeks` | damaged file whose seeks must decode from the start; `Probed::preload_advised()` is then true |

- Only a file with nothing playable is an error (`Unsupported`, `Corrupt`, `Io`, `NotFound`).
- The operator is told only of damage they hear (`MediaWarning::is_audible`: `Missing`, `Unreadable`, and `Truncated` by more than `HEADER_SLACK`, as a lossy file can lose a block mid-file that way); the engine's `damaged_media` notice counts only those. The others still steer seeking but are never shown: a whole library of good MP3s whose Info header counts its own frame is `Truncated` by one frame (Q763).
- Damage while streaming is handled exactly as the probe handles it: `StreamHandle::warnings()` lists everything met (probe-reported damage reappears; anything else means the file changed after its probe). The stream reads nothing past the probed length.
- Seek policy for damaged files (`Probed::seeking`, passed in `StreamRequest`): `Direct` (undamaged, and truncated-only PCM, container seeks), `Indexed` (checkpoint hashes verify the seek), `FromStart` (decode forward). Why and how: `references/decode-details.md`.
- A disk worker does at most `step_frames` (`DEFAULT_STEP_FRAMES`) of seek decoding per step then serves its other streams, so one slow seek never starves them.
- Known limits: symphonia's FLAC reader stops at damage in a very short file (reported `Truncated`); an Ogg file whose damage defeats the length scan has no declared length, so audio lost at its end cannot be reported; in a damaged Vorbis file the page after a lost page plays in its place and silence comes a page later (playback, preload and seeks all agree on that timeline).

## Disk streaming
- `DiskStreamer::new(StreamerConfig)` starts disk workers (`DEFAULT_WORKERS`) that decode and resample each stream into its voice's ring, about `buffer_ms` (`DEFAULT_BUFFER_MS`, 2000) ahead, and opener threads (`DEFAULT_OPENERS`) that only open files.
- `prepare(StreamRequest { media, info, seeking, slices })` checks the slice table against `info` and the open-stream limit (`DEFAULT_MAX_STREAMS`), creates the ring, hands the stream to a worker, and **does no I/O**. It returns a `PreparedStream`; `into_voice(voice, cue_outputs)` makes the silent `VoiceStart` (with `slices` and `link`) and keeps the `StreamHandle`. Dropping the handle cancels the stream.
  - A `StreamFor::Guest` (`prepare_for`; an audition's) is one of `GUEST_STREAMS` (32) besides that limit, with a worker, an opener and loop budgets (`GUEST_BUDGET_BYTES`) of its own; past them it is refused. The others' limits, workers and budgets do not see it.
- `prepare_at(req, device_rate)` is the same for a voice on a device at another rate than `StreamerConfig::device_rate` (AUD-02: each output device runs at its own rate): the file is resampled to that rate and `slices` are frames at it. `rescale(table, from, to, total)` turns a table planned at one rate into the same table at another (bounds rounded to the nearest frame, contiguous entries kept contiguous, inside the file, no empty entry); `frames_at_rate` converts one count.
- **Primed** (`is_primed`): the first chunk (4096 frames, or the whole stream if shorter) is in the ring; the cue counts as loaded. `is_finished`: every frame of the plan is in the ring. The blocking `wait_*` helpers are for I/O threads and tests, never the control thread.
- Once the worker lets go of the ring (the voice or the handle was released, or the stream failed), `wait_written`, `wait_fed` and `wait_cut_seen` end at once, `wait_fed` with the error if it failed: nothing more is coming. `is_finished` stays false for a stream released before it finished.
- Each worker step is bounded: one 4096-frame chunk, or `step_frames` of seek decoding, or one chunk of a loop exit's buffer. Streams take turns round-robin.
- **Resampling** (`resample.rs`): rubato's synchronous FFT resampler when file rate differs from device rate, pass-through otherwise. Device frame `p` is the signal at `p / device rate` whether reached by reading or by seeking (a seek restarts the resampler on a chunk boundary one chunk early and discards its delay). Length is exactly `round(frames * device rate / file rate)` (`MediaInfo::frames_at`).
- Preloaded media goes through the same resampler and ring, so it plays exactly as streaming does.
- **Timecode** (`ltc.rs`): `Media::Timecode(LtcSpec)` is a Timecode cue's LTC, made by the worker at the device's rate (no file, no resampling), one channel. Sample `k` is placed by exact integer arithmetic on the real frame rate, so the frames advance with the device's sample clock that consumes the ring; seeks are exact.
- With an end (exclusive: the end frame itself is never sent) the stream runs from the start frame through the frame before the end frame, then one more bit: a reader (libltc too) counts a bit only once the edge opening the next one closes it, so the stream sends that rising edge (every frame ends low), holds it half a bit and falls to silence.
- Without that closing edge the last frame sent would never be read. A cue 1:00:00:00 to 1:00:10:00 sends up to 1:00:09:24; a reader reads 1:00:09:24 and never 1:00:10:00.
- With no end it is one whole day of labels from the start frame, wrapping at midnight (index modulo `frames_per_day`), with no tail. The engine plays it as an endless loop (`PlayCount::Endless`), so the cue runs until stopped and reports no length; at a drop-frame rate the loop's seam is rounded to a whole sample once a day.
- Each LTC frame is the SMPTE 80-bit word (BCD time, drop-frame flag, polarity bit making the zeros even, sync word 0x3FFD) biphase-mark coded at `LTC_LEVEL` (-6 dBFS) with edges smoothed by one pole (about 25 µs rise). The engine routes it to the cue's one output at unity and ignores level ramps, ducks and stop fades for it (a stop has only the declick).
- **Live** (`Media::Live(LiveSpec)`): a Mic cue's input, with no file and no worker. `prepare_at` hands it to `DiskStreamer::live`, which makes the voice's ring a tap of the input stream (`InputTaps::tap`, `input.rs`); the input callback fills it, so it is primed at once and never finishes. A seek is ignored (live sound has no position) and a glide is refused. Latency and drift are skill `devices`, "Audio inputs".
- Loops are unrolled into the ring ahead of time, so a loop's own seam never waits on the disk. Trims and start offsets are seeks.
- **Underrun** from a slow disk gives the mixer's underrun behaviour (silence, counted, resumes where it left off). The operator sees an `underrun` notice on the cue and a `disk_behind` workspace warning (skill `engine-lifecycle`, diagnostics).
- **Failures.** A stream that cannot continue (read error, file shorter than or no longer matching its probe, worker panic) sets `StreamHandle::error` and lets go of its ring. Publication order is the invariant (see Must not break).
  - A read that meets the failure after some frames gives those frames (`Pipeline::read`; resampled: up to the chunk the failure falls in, less the resampler's delay) and the stream writes them; the next read gives the error (`Pipeline::short_read`). So the voice plays up to the damage, and the engine fails a playing cue only where its voice ends (skill `engine-control`), not when the stream, reading up to `DEFAULT_BUFFER_MS` ahead, first meets it.
  - At a rate other than 1 the run (`varispeed::Feed`) keeps those frames too, makes its played frames up to the damage from silence after it (the stretcher's or resampler's look-ahead), and fails on the first played frame on or past it. It never reads the file again, so a loop does not play its good part on.
  - A movie's sound track is read by symphonia's MP4 reader, which reads every track's samples in time order: missing picture data stops the sound's stream at that time too.
- Dropping the `DiskStreamer` tells workers and openers to stop and does not wait, so a worker or opener blocked on a stalled disk cannot hang the caller.

### Opener pool: isolating hung volumes
A file (`Media::Path`, `Media::Reader`) is opened on the opener pool, in order, by whichever opener is free, and the opened decoder is handed back to the stream's worker. Preloaded media is built by the worker (no I/O).
- A hung open holds one opener and its own stream, never a worker: open streams keep refilling.
- Opens are filed by volume (`volume_of`; the engine passes its probe gate's volumes, the media watch's `bucket_of`). One volume's opens hold at most `openers - 1` openers at once (all of them only with a single opener); a free opener takes the oldest job whose volume is under that cap.
- The cap is not 1 because `/` mixes the local disk with automounts: a cap of 1 would let one hung automount block every local open.
- Opens hung on several volumes can still hold every opener between them (one NAS exporting two shares). So when an open on a volume with nothing in flight finds no free opener, the streamer starts an extra opener at once, at most `MAX_EXTRA_OPENERS` beyond the pool (the same bound as the probe pool's `MAX_ABANDONED_WORKERS`).
- An extra only takes an open on a volume with nothing in flight, so opens queued on a dead volume never use up the extras (each dead volume holds at most one); it exits as soon as there is none. Spawn decisions are made under the queue lock and the spawns after releasing it.
- Past the bound no thread starts: an open on yet another volume waits for a free opener, and a started cue on it breaks after the engine's start limit (skill `engine-control`). Streams already open and preloaded cues are never affected.
- A stream whose open has not answered is neither primed nor failed. A stream dropped while its open waits in the queue is never opened.
- `StreamerConfig::before_open` (feature `test-support` only) runs on the opener just before a path is opened, so tests can stand in a stalled volume. A test that stalls a cue's first open gates the file before the show is built, or sets `prime_cues = 0`: the playhead's prime queues the open at once, and a gate set later races it.

### Loop cache
- The first play of a loop entry (`Infinite`, or `Times(n)` with plays to come) that starts at its first frame is recorded as it goes into the ring: exactly the device-rate frames written, after decoding and resampling. Later plays are written from the recording instead of seeking back, several per worker step for short loops (up to one 4096-frame chunk).
- Why: tight loops cost a copy, and every play of a lossy loop is the same frames (an AAC or MP3 decoder restarted by a seek gives slightly different output each time). For lossless files the output is bit-identical to seeking (tested for WAV and FLAC; not proven for every rate pair).
- Damage met in the first play is reported once; later plays repeat its silence.
- Bounds: a play of at most `loop_cache_bytes` (`DEFAULT_LOOP_CACHE_BYTES`) per stream, one loop at a time (dropped when the cursor leaves the entry or a devamp cuts it), taken from the streamer-wide `cache_budget_bytes` (`DEFAULT_CACHE_BUDGET_BYTES`, for loop caches only) and allocated with `try_reserve_exact` on the disk worker.
- A loop over a bound, or when the budget or allocation fails, seeks once per play (the next play tries again).
- A loaded cue records its cache while its ring is first filled, before the voice starts.
- Report with `StreamHandle::cached_frames`/`cache_bytes` and `DiskStreamer::cache_bytes`.

### Loop exits
Leaving a loop early (devamp) is the one place the ring cannot be ahead: it is FIFO and full of loop plays that will not be heard.
- The worker decodes each loop exit's continuation (the slice table unrolled from the slice after the loop) for `exit_ms` (`DEFAULT_EXIT_MS`, 250 ms) into an exit buffer published on the voice's `StreamLink`; later plays of a loop within it are copied from its first play.
- At the exit the voice plays that buffer while it drops the stale plays from the ring; the worker refills the ring from where the buffer ends (`StreamHandle::last_resume` reports where, for diagnostics).
- The 250 ms gives the worker time to notice the freed ring (5 ms poll), seek (fresh demuxer and pre-roll, up to about 10 ms on long compressed files) and decode a first chunk, with up to one 8192-frame device block still taken ahead.

**Build order (prevents starvation and missed exits)**
- The first chunk goes into the ring before any exit is built, so a cue primes as fast as one without loops.
- After it, no frame of a loop is written to the ring until that loop's own exit is decided (built or refused). So a devamp of a loop the voice reached through the ring always finds its exit ready. Loops inside the first chunk are caught up on first.
- Exits of loops that an exit buffer reaches (the voice can be in them before the ring holds their frames) are built nearest first, whenever the ring is at least two chunks ahead of the voice (8192 frames, or half the ring if smaller). Building them therefore never starves the ring. A dense table (60 slices of 100 ms, every other looping) never underruns (tested).
- A devamp before exits are ready (within the first chunk of a cue starting in or just before a loop, or out of a loop reached through an exit buffer right after priming) takes the fallback.

**Memory**
- One buffer per distinct loop exit: `exit_ms` x channels x 4 bytes, capped per stream by `exit_bytes` (`DEFAULT_EXIT_BYTES`) and taken from the streamer-wide `exit_budget_bytes` (`DEFAULT_EXIT_BUDGET_BYTES`). This budget is separate from the loop caches' so optional cache memory never crowds out exits. Allocated fallibly on the disk worker.
- An exit put off because the budget was full is built when the stream is idle and the budget has room (nearest first among loops the voice can still reach). One over the per-stream cap, or whose allocation failed, stays refused.
- Exits are freed with the link when voice and stream are done. A voice start the mixer leaks (`leaked_returns`) keeps its link, so its exits' bytes stay reserved for the run; that only reduces other streams' room.

**Fallback** (exit refused, put off for budget, or not yet built): the devamp is carried out the same way, but at the boundary the voice has nothing to play until the worker has cut and refilled the ring behind the stale frames. That is an underrun (silence, counted) of about one worker poll plus a seek and a chunk; playback then continues exactly where it was.
- Whether the voice uses an exit is decided when the devamp is accepted and sent with the cut, so voice and worker always agree even if the exit appears in between.

## Playback rate (AUD-13)
- `Speed` (`speed.rs`) is a rate (0.03 to 33, held there) and whether the pitch is kept. **Rate 1 takes the old path untouched**, sample for sample, whatever the pitch switch says (test `speed.rs`); the mixer and the real-time thread never see a rate.
- At another rate the slice table, the voice and every frame dated by the engine count **played** frames (device frames as heard): file frame `p` plays on played frame `p / rate`; `plan_at(..., speed)` plans in them, and the shortest loop is judged on file time.
- `varispeed.rs` makes the played frames on the disk worker: a `Feed` reads the table's file frames in the order they play (loops unrolled, spliced at every boundary so a loop wraps without a seam, each pass a whole number of played frames so loops never drift), then either resamples them (own windowed-sinc resampler: the pitch follows the rate) or stretches them with `signalsmith-stretch` (the pitch is kept).
  - A loop's cache holds one pass; the run reads on past the last pass's end (its filters look ahead, and that end may move), which comes from the file (test `counted_slices_play_their_passes_at_any_rate`).
  - The stretcher's input and output latency is read ahead and dropped, so a start is on its sample. Each step is bounded (`READ_FRAMES`, `HOP_FRAMES`, `STEP_WORK`).
  - The resampler's filter is as long as it is at rate 4 at any faster rate (`LONGEST_AT`), so a voice's work per played frame stops growing there (test `the_resampler_does_no_more_work_at_33_than_at_4`); above it the cutoff comes down (not below 2/3 of the played band) to keep fold-back out, which dulls the top of the band at extreme rates (numbers in `varispeed.rs`).
- A seek or loop exit starts a new run; with the pitch kept two runs that meet are crossfaded over `blend_frames` (5 ms), since the stretcher's phases differ.
  - Each exit buffer keeps the `blend` frames its run made past it (`Exit::tail`): the run written after the buffer fades in from them, and a voice leaving a loop at or near the buffer's end fades out of them, so it never needs the ring for that.
  - A cut keeps `blend` frames of the loop after the boundary in the ring whether or not the voice uses an exit (with none, the voice fades them into the continuation). The fade is the same whichever comes first, the worker's cut or the voice's boundary (test `a_devamp_with_the_pitch_kept_crossfades_in_either_order`).
- **Gliding** (`prepare_gliding`, a Fade cue moving an Audio cue's rate): `req.speed` is rate 1 and the table is in file frames; `Gliding { line, fade_in, fade_out, envelope }` says how fast the run goes along the table from moment to moment (`RateLine`, core) and carries the built-in fades, which lie on the file and so are applied here, not by the mixer.
  - The voice counts the frames played as one slice played once: loops, devamps and end edits of a gliding voice are worked out by the engine, which replaces the voice to play anything else.

## Slices, loops and devamp (AUD-11, AUD-12, CT-16)
`plan(range, marks, plays, start)` builds a slice table in device frames: the in/out range cut at `marks`, `plays[i]` (`Times(n >= 1)` or `Infinite`) for slice `i` (empty = each once), starting at `start` inside the range.
- A start inside a looping slice splits it into a one-play entry and an entry for the remaining plays, with the same `index`. Bad input is a `PlanError`. `total_frames` is `None` if anything loops forever.
- The engine uses that start for a seek (`control/plan.rs` `cue_slices_from`): a click in a slice played `n` times plays the rest of that pass then `n - 1` more, in a looping slice it loops on, past a loop it is reached, and a point at the out point plays the last slice's next pass, if any.
- The same table drives the disk stream (unrolls it into the ring) and the voice (counts frames to find boundaries), so both agree exactly.
- A table never changes under a playing voice but for its end (`set_end` below) and devamp cuts: the ring holds its loops ahead. Slices or counts edited while a cue plays replace the voice in step with one planned anew (skill `engine-control`; a Video cue's sound takes its picture's new plan, skill `video`).
- **Skipped slices** (a play count of `Skip`, QLab's 0) never reach this crate: the engine's `control/plan.rs` plans a skipped slice as one played once, so the checks judge only what plays, then takes its entries out of the table (all skipped: `PlanFailure::NothingPlays`, no table).
- So a table's entries need not be contiguous in the file nor its indices consecutive: neighbouring entries of a skipped slice keep their own frames and `index`. The stream seeks whenever the next entry does not start where the decoder stands (as for a loop or a start offset), so the last frame of the slice before a skipped one is followed in the ring by the first frame of the next slice that plays: sample-exact, no gap.
- Lengths, offsets, the fade-out and loop exits all follow the table, so they count only what plays.

**A new end while it plays** (`StreamHandle::set_end(entry, frames)`, sent with the voice's `CommandKind::EndAt`): entry `entry` becomes the table's last, `frames` long, taken on the worker's next step (it is woken), the same way the voice takes it.
- Shorter: nothing past it is written; frames already in the ring past it are never read, as the voice stops there.
- Longer (the last entry, played once, inside the file): written on from what the ring holds of the entry, so a shortening followed by a lengthening neither repeats nor misses a frame (`last_written`).
- A devamp's cut starts that count afresh: from then on it is what the exit buffer and the ring have of the entry since the cut (`jump`), so shortened, devamped and lengthened again it still neither repeats nor misses a frame.
- Known limit: an exit buffer is made once. Made while the table ended a few ms after the loop, it stays that short when the end moves later, so a devamp just before the loop's boundary can underrun for as long as the worker takes (silence, counted; no frame lost).
- A shortening that drops later entries the ring may hold seals the stream: its last entry never grows again (the engine never asks it to). A looping entry never changes length.
- Until the worker has taken it the stream does not count as finished (`is_finished`, `wait_fed`, `wait_written`), so the offline driver never renders ahead of a lengthening.

**Minimum loop length.** Every play of a loop is one `LoopReached` event and one boundary for the voice, so a loop of a few frames would flood the 1024-entry event queue and keep the mixer at its boundaries.
- The engine builds tables with `plan_at_rate(range, marks, plays, start, device_rate)`: `plan` plus `check_loop_lengths`. Every entry that plays a slice again (more than one play, or the rest of a slice split by a start offset) must be
  at least `min_loop_frames(device_rate)` = `MIN_LOOP_MS` (50 ms) in whole frames, rounded down, less one frame of slack for slice times rounded to frames (2399 at 48 kHz). Otherwise `PlanError::LoopTooShort { slice, frames, min }`.
  Exactly the minimum is accepted; slices that play once may be any length.
- 50 ms matches the floor of core's `MIN_SLICE_SECONDS` and keeps 128 looping voices to about 13 loop events per 5 ms control tick.
- `plan`, the disk stream and the mixer still accept shorter loops (existing callers and tests use them); with the loop cache even a one-frame loop costs one copy per chunk, not a seek per play, but its events are unbounded. So engine paths must use `plan_at_rate`.

**Events** (exact sample `at`):
| Event | When |
|---|---|
| `LoopReached { slice, count, at }` | a play of `slice` ended and it plays again from `at`; `count` plays done |
| `SliceEnded { slice, at }` | the slice's last play ended; the next slice, if any, starts on `at` |
| `DevampScheduled { at }` | a devamp was accepted, or the same devamp (same `stop`) was sent again while pending; `at` is where the voice leaves the loop unless an underrun intervenes |
| `MoveEnded { at, moves }` | the voice plays through its current patch only from `at`; `moves` counts `MoveVoice`s taken since start (wrapping) so the control thread can tell a move still on its way |
| `DevampIgnored { at }` | a devamp that cannot be carried out: no such voice playing, no slice table, a slice that does not loop, a different devamp (other `stop`) pending, one needing a cut while an earlier cut still waits to be sent, or no `link` when needed. Playback unchanged |

Voices without a slice table report only `VoiceFinished`.

**Devamp** (`CommandKind::Devamp { voice, stop }`, CT-16) leaves the current loop at the end of the play under way when the command applies (a devamp on a loop boundary sample exits at the end of the play that starts there).
- **Non-looping slice** (a cue played once, a bridge, an outro): a devamp there is `DevampIgnored`, with `stop` too, and changes nothing; the next loop keeps looping (C-D3, Q225). A slice loops if it is played more than once, in every pass, its last included: `slice_loops` on the table, and `VoiceStart::in_loop` for a table that starts in a loop's last pass (the engine tells it from the plan, `Planned::loops`).
- **Idempotent.** A devamp equal to the pending one (same `stop`) changes nothing (no second devamp, no new cut) and is answered with `DevampScheduled` at the pending boundary again. The cue engine's re-send after a resume relies on this. A different `stop` while one is pending is `DevampIgnored`.
- `stop: true` ends the voice there (`SliceEnded`, then `VoiceFinished { reason: OutPoint }`).
- `stop: false` continues with the next slice. If more plays of the loop may already be in the ring, the voice publishes the boundary on its `StreamLink` and plays the loop exit's buffer at the boundary; the worker stops unrolling there,
  writes the continuation from the end of the exit buffer and publishes where it starts; the voice skips the stale frames in between. This holds however full the ring is and however close the devamp comes (tested at 1 frame, 85 ms and 4096 frames before). A devamp before the ring reaches the boundary skips nothing.
- To start the next cue when the loop ends, the engine uses `DevampScheduled.at` (schedule the start in the block containing it) or reacts to `SliceEnded`.
- If the disk worker cannot place the boundary in the table, the stream fails (`BadSlices`) and the voice ends, rather than waiting forever.

**A devamp while an earlier devamp's exit buffer plays** is carried out like any other, at the end of the play under way (vamp A, a bridge shorter than the exit buffer, vamp C: a devamp in C leaves C at the end of that play even if the boundary falls inside A's buffer).
- Cuts are dated in voice frames (frames of the plan played, exit buffers included); only the disk stream maps them to ring positions, so the voice needs no ring position.
- The link carries one cut at a time. A devamp arriving before the disk stream answered the previous cut (normally within one 5 ms poll of the previous boundary) is accepted and answered at once, and its cut is sent when the answer is in, even if the voice has passed its boundary meanwhile (it then plays the new exit buffer and waits for that answer too).
- Only one cut waits: a further devamp that needs a cut before then is `DevampIgnored`, because a dropped cut would make the disk stream map the next one from the wrong place.
- Second line of defence: the disk stream fails the stream (`BadSlices`, the voice ends) for a cut that is not on the end of a play of a loop, instead of cutting anywhere else. A randomized test drives tables and devamp sequences with the worker held at random against a reference model; keep it passing.

**Integrated fades with slices** follow the file frame played, every pass (skill `audio-mixer`, integrated fades): the fade-out ends on the last frame of the table's last entry, and any play of a slice whose frames lie in a fade (a loop, a slice played again, the frames after a devamp's jump) has that stretch of it.
- A devamp stop ends at the loop boundary without the fade-out.

## Waveform overview (AUD-14)
`waveform.rs` builds the data the waveform editor draws (drawing and drag editing are in the mac app). It runs on a worker thread, never the control or audio thread.
- **Format.** `Waveform { sample_rate, frames, channels, levels }`. Level 0 holds one `Peak { min, max }` per `BASE_FRAMES` (256) frames per channel; each further level merges neighbouring buckets by 2 (a zoom step never loses more than 2x resolution) until one bucket covers the file; the last bucket of a level may cover fewer frames. Peaks are `i16` (full scale 32767). Samples are clamped to +-1 first (a float file's overs show as full scale) and NaN/inf count as 0.
- **Positions are file frames at the file's own rate**, the unit trims and slices use in the show file (seconds from the start of the file; `plan` takes frames), so `seconds x sample_rate` is the frame to ask for.
- `WaveformBuilder::new(rate, channels, expected_frames)` / `push(interleaved)` / `finish()` is pure; the result does not depend on chunking. It reserves for `expected_frames` once and ignores frames beyond them, so a file longer than its probe cannot grow it.
- `build_waveform(media, &info, &cancel)` decodes with the regular decoder (no second path) in 4096-frame reads. `info` is the probe from cue load (not probed twice). `cancel` is checked before every read and gives `WaveformError::Cancelled`.
- `build_waveform_with(.., on_partial)` also hands out `WaveformPartial { wave, total_frames }` (one merged level of the whole buckets read so far, at most `MAX_PARTIAL_BUCKETS` wide) every `max(frames / MAX_PARTIALS, MIN_PARTIAL_FRAMES)` frames read: so at most 32 per build, each covering more than the last, never at the very end, none once `cancel` is set.
- Partials are frame-counted, so deterministic; the reader's sink also drops any after cancel. The engine cuts each waiting request's columns from it (`waveform_partial`); an overview that disagrees with the probe is dropped.
- Damaged media still gets a waveform: `WaveformResult { waveform, warnings }` (missing frames are silence in it). Fewer frames than probed gives a waveform of the frames present plus `Truncated`; more is read only up to the probed length. Channels or rate differing from `info` is `MediaError::Changed`; unplayable is `WaveformError::Media(..)`; a decoder panic is `Corrupt`.
- `Waveform::range(channel, start, end, buckets)` returns `buckets` min/max pairs over `start..end` from the coarsest level that still has a source bucket per output bucket (level 0 if even that is too coarse: output buckets repeat source buckets, so the editor reads samples directly at finest zoom). `end` is clamped to the file; edges round outwards by up to one source bucket. Empty for an unknown channel, `buckets == 0`, or an empty or inverted range; never more than `MAX_RANGE_BUCKETS`.

## Reference files
- `references/decode-details.md`: read when touching `pcm.rs`, `mp4_priming.rs`, `mp4_check.rs`, `riff_check.rs`, the seek index or `Seeking` policy, position/priming rules, or changing the symphonia version.
