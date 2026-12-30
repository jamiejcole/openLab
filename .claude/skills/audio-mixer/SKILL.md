---
name: audio-mixer
description: "Load when changing or reviewing the mixer in engine/crates/audio (mixer/, controller.rs, gain.rs, meter.rs, offline.rs) or its effects (effects/): commands, horizon, voices, pause/resume, fault stages, fade curves, routing, ganging, queues, meters, offline driver, or anything sending it commands."
---

# Real-time mixer (`openlab-audio`)

The mixer renders voices into the device buffer on the audio thread. The control thread talks to it only through `MixerController`. Decoding and disk streaming are skill `audio-streaming`; the device callback and loss policy are skill `devices`; who sends the commands and why is skill `engine-control`. The generic RT rules (no alloc, locks, syscalls, logging) are in CLAUDE.md.

## Must not break
- Nothing `process` reaches allocates, locks, makes a syscall or logs. All buffers are sized in `Mixer::new` from `MixerConfig`. Each RT path is tested under `assert_no_alloc`; add a case when you add a path.
- A panic in `process` never crosses the FFI boundary: `process_guarded` (`catch_unwind`) outputs a silent block, counts the fault, and still advances the clock.
- A fault is confined to its unit (voice, command, patch, output, master, meters) and escalates only at `FAULT_LIMIT` within `FAULT_WINDOW`. Voices and pending commands survive every reset.
- A queued Stop or Panic is never overtaken by a start that was already queued: the engine schedules starts no later than one block ahead, and held or pending commands cannot be withdrawn.
- A stop of the whole show is not held up behind ramps: a batch of only stops overtakes batches of only ramps.
- Output is independent of block size and of how commands were batched. Equal-`at` commands apply in send order.
- A voice without effects takes the path it always took, bit for bit. No tail rings for ever, and no tail keeps a new voice or new effects out.
- A command is never lost: when a queue or the pending set is full it waits or applies late.
- Gains reach the output only through the de-zipper or an explicit ramp: no gain step may click, and with a standard curve a falling ramp is the time-reverse of the rising one (a Fade cue's shaped ramp may have different rising and falling sides).
- Meter peaks are never reported under another voice's id.
- Never free a box on the audio thread: leak it and count `leaked_returns` (expected 0).
- A resume dated before its pause is ignored, and so is any command for a voice dated before its start; the control side guarantees it never sends one (skill `engine-control`, `Outputs::voice_date`).

## Threads and queues
- `Mixer::new(config)` returns `MixerController` (control thread) and `Mixer` (audio thread). They share only preallocated `rtrb` SPSC queues and atomics. `openlab-audio` does not depend on `openlab-core`; the engine translates core `Action`s into mixer commands.
- The controller schedules time-stamped `Command`s, polls `Event`s, frees what the mixer returns, and reads the clock (`samples_rendered`), counters and meters.
- Counters: faults, faulted voices and stages, `underrun_frames` (disk-fed voices), `live_underrun_frames` (live voices, `VoiceStart::live`: a Mic cue's input running short is not the disk's), `dropped_events`, `leaked_returns`, `pending_full_blocks`, xruns.
- `Mixer::process(out, frames)` fills an interleaved `f32` buffer. Device callback and offline renderer both call `process_guarded`.

| Queue | Direction | Capacity | Contents |
|---|---|---|---|
| commands | control to audio | `COMMAND_CAPACITY` 1024 (+ `GUEST_COMMANDS`, kept for guests) | `Command { at, kind }` |
| effect events | audio to control | `EVENT_CAPACITY` 1280 | `EffectEvent` (`poll_effect_event`), kept apart from `Event` so that only who gives voices effects has to know them |
| events | audio to control | `EVENT_CAPACITY` 1280 | small `Copy` `Event` with exact sample `at`; when full, dropped and counted. Not sorted by `at` within a block |
| returns | audio to control | commands + `PENDING_CAPACITY` + `GUEST_COMMANDS` (theirs pending) + 4 x voices, `GUEST_VOICES` among them, + 3 x places for effects on outputs, + 1 | `Box<VoiceStart>`, effect chains and `RampSet` lists the mixer is finished with |

## `MixerConfig` limits (validated in `Mixer::new`)
| Field | Default | Limit |
|---|---|---|
| `sample_rate` | 48000 | 1 to 384000 |
| `output_channels` | 2 | 1 to 64 (device outputs: the columns of every patch matrix) |
| `cue_outputs` | 128 | 1 to 128 (`MAX_CUE_OUTPUTS`): the rows of every patch matrix, the most a voice can use |
| `max_block_frames` | 1024 | 1 to 8192; internal chunk size, any device block size is accepted and split |
| `max_voices` | 128 | 1 to 4096 |
| `max_voice_channels` | 8 | 1 to 64; a device's mixer (`host::device_mixer_config`, also the base of every other output device's) raises it to the widest cue, `MAX_MIC_CHANNELS` (24), so the mixer never refuses a Mic cue the model accepts (`a_mic_cue_of_the_most_channels_plays`) |
| `patches` | 8 | 1 to 64 |
| `lookahead_ms` | 500 | 10 to 60000 |

**Guests** (`guests.rs`; auditions). `Mixer::new` allocates on top of the configuration: `GUEST_VOICES` (32) slots at the end of the pool, used only by a `VoiceStart::guest` (the others never use them: each part is full on its own, and the others sit where they would without guests, so sums are bit-equal), and one patch after the configured ones (`silent_patch`) that starts silent, ignores routing and takes guests only.
- Their effects have what the others leave free of `EFFECTS_BUDGET`, at most `GUEST_EFFECTS_BUDGET` (6 % of a core): `admit_guest_effects`, `guest_effects_budget`. On top of a full budget they would make a 64-frame block late (measured with `cpu_budget.rs`). The others are admitted as if there were no guests. `make_way` looks at each part of the pool alone, so a guest's tail never makes way for another voice nor the other way round. `EffectLoad` tells the parts apart by pool slot.
- `send_guest_batch` and `send_guest_effects` keep at most `GUEST_COMMANDS` (256) in the queue and the pending set, both that much larger; the rest wait on the control thread, `withdraw_guests` drops them. A guest reports no loops or slice ends.
- Cost: about 9 MiB (measured) per output device's mixer at 24 channels a voice, 128 cue outputs and 1024-frame blocks; processor time only while guests play.

## Faults
- The mixer notes the stage it is in (a plain field write) and `process_guarded` blames a panic on it.
- Each unit keeps the blocks of its last `FAULT_LIMIT` (3) faults in a fixed array. That many within `FAULT_WINDOW` (16) `process_guarded` calls (about 170 ms at 512 frames, 48 kHz) is the limit. A unit faulting every block or every other block is dealt with; a one-off fault, or faults further apart than the window, cost only their blocks.

| Stage | On a fault | At the limit |
|---|---|---|
| a voice's render (pool index) | nothing more; the window resets when the slot plays another voice | finished with `FinishReason::Faulted` (start goes back, meters flush, `faulted_voices` counts it) |
| a voice's effect chain (a panic caught around the chain alone, or a sample that is not a number) | the chain is taken out for good, the voice plays on dry (one that only rang is over), no block is lost: `EffectEvent::Faulted`, `faulted_effects` | none |
| the effects of an output (as a voice's) | they are taken out for good, what plays through the output goes on dry: `EffectEvent::OutputFaulted`, `faulted_effects` | none |
| applying a command to a voice | the command is gone; the voice, in whatever state, is finished `Faulted` at once | none |
| a patch matrix (mixing its bus, `SetPatchRouting`, `RampPatch`, `SnapPatch`) | every gain 0, bus cleared; `StageFaulted { Patch(k) }` | disabled: not mixed (its voices play on unheard), routing commands ignored |
| a device output (master applied, meter peak) | nothing to reset; `StageFaulted { Output(o) }` | disabled: silent |
| the master (or `SetMaster`) | gain to unity, so one fault costs one block; `StageFaulted { Master }` | disabled: bypassed at unity, `SetMaster` ignored |
| the meter flush | the block's peaks dropped; `StageFaulted { Meters }` | disabled: meters no longer published |
| none of these (taking commands off the queue, scheduling, the copy out) | nothing more | rebuild: every patch silent, master unity, every unit enabled, `dev` cleared; `StageFaulted { Mixer }`. Voices and pending commands kept |

- **A faulted block costs every voice the same frames.** The block is silent and the clock advances. Each voice notes the sample it has been rendered up to (`Voice::upto`); after the fault every other voice still active plays on, unheard, from there to the block's end (`catch_up`: the normal render into buses nobody mixes), whichever stage faulted.
  - So voices started together stay in step, every such voice is on the mixer clock, and events (`VoiceFinished` included) carry their true samples. A source short of those frames underruns as usual.
  - The voice whose own render the fault hit in is not rendered again in that callback (one fault is one panic): it stays where the fault left it, up to a block late, until it ends or is dropped at the limit.
  - Each other voice plays on under its own `catch_unwind`. A panic there is a second panic in that callback (the panic hook runs again); it is caught, that voice stays where it got to, and the next block blames it if its render is what is broken.
  - Commands dated inside the faulted block apply at the start of the next block.
- A start that never reached the pool, or a voice that left the pool inside `finish` before being reported, is still reported as `VoiceFinished { Faulted }`.
- `StageFaulted { stage, at, disabled }` is counted in `faulted_stages` just before it is queued.
- A disabled unit is also published as bits in preallocated atomics (`MixerController::disabled_units`: `u64` masks of patches, outputs, master, meters; cleared by a rebuild), so a report lost to a full event queue is still found.
- The control thread answers from its own copy of the settings (skill `engine-control`, mixer faults). Every reset reuses the mixer's buffers. The panic itself (payload, hook) allocates, which is acceptable only on a faulted path.

## Scheduling horizon
- Every command goes through a hold queue on the control thread ordered by `(at, send order)`. `MixerController::pump()` releases commands whose `at` is within `lookahead_ms` of `samples_rendered`, in that order, and stops at the first batch that does not fit the command queue.
- The engine control loop calls `pump()` every tick (at most 5 ms apart); `send` and `send_batch` pump too.
- `send` never drops a command; beyond the horizon or with a full queue it waits on the control thread (`held()` counts them).
- The mixer holds only near-term commands, so a far-future schedule cannot delay a stop.
- `send_batch` (and `ramp_gang`) publishes with one queue write (single commit): the mixer sees all or none. A batch larger than the queue is refused with `BatchTooLarge`.
- Every command is stamped with its send order; the mixer uses it to break `at` ties, whether sent alone, in a batch or held first.
- **Stop overtakes ramps.** A batch of only `StopVoice` (or a `Release`, a `HushVoice` or a `StopShow`) goes ahead of batches of only ramps (changes to effects count as ramps), never ahead of a start, a move or a mixed batch. A ramp neither starts, resumes nor ends a voice, so overtaken ramps apply later to a voice that is fading out or gone (ignored). Without it, a Panic sent after more ramps than the queue holds would wait for them.
- The control thread sends stops that accompany nothing but ramps (Panic, Stop All holding a running Fade cue's levels) as a batch of their own, first (`stops_apart` in `engine/crates/engine/src/control/mod.rs`). Stops sent with anything else go with it and do not overtake.
- **A run of ramps is one command.** `ramps_together` (same file) turns each run of `Ramp`s of one voice with the same `at` and fade into one `RampSet` (level edit on a playing cue, volume-limit narrowing, Fade cue start, grown patch). A longer run is split at `MAX_RAMP_SET`, with parts on the same date, so one command's cost on the audio thread is bounded.
- A `RampSet` takes one queue slot and every gain starts on one sample: no block renders part of it. If the queue has no slot it waits whole on the control thread; if the pending set is full it applies late, all of it. A lone ramp stays a `Ramp`.

## Real-time mechanisms
**Pending set.** Released commands wait in a binary heap preallocated for `PENDING_CAPACITY` (4096), ordered by `(at, arrival)`. Pull and apply cost O(log n).
- If the heap is full while commands wait in the queue, they apply late rather than being lost; each such block counts in `pending_full_blocks` and one `Event::PendingFull` is sent per episode.
- During such an episode a batch can be pulled partly in one block and partly in the next, so a gang may move on different samples. `PendingFull` marks when this can happen.
- With the horizon, the heap fills only when more than 4096 commands fall within the lookahead.

**Return queue.** A `VoiceStart` is boxed on the control thread and moved in via `StartVoice`; a `RampSet` carries a boxed gain list.
- When the voice ends or is rejected the box returns, so rings and routing vectors are freed on the control thread. A `RampSet`'s list returns when applied, or ignored for an unknown voice.
- The queue has room for every box the mixer can hold, and `pump` drains it first. If ever full, the box is leaked and counted.

## Timing (NFR-21, NFR-22)
- `SampleTime` is a `u64` frame count at the device rate (each mixer its own: `MixerController::sample_rate`). The mixer's clock is frames rendered, published after each `process` as `samples_rendered`.
- Every command carries an absolute `at`. The mixer splits each block at command boundaries and applies a command before rendering sample `at`. A command whose `at` has passed applies at the start of the next block.
  - **A ramp of one voice's gains cuts up that voice alone** (`Mixer::take_ramps`, `Part`): the ramps due before the next command of another kind are held for the segment, at most `RAMPS_AHEAD`, and `render` applies each to its voice on its sample. A Fade over many voices does not cut the others, the patches and the outputs into parts of a frame or two. After a fault those still held wait again.
    - The sound is that of blocks cut up for all, bit for bit, for voices without moves that neither slip nor starve. With moved (gliding) levels it differs by at most about 7e-7, and `MoveEnded` may come later within the block; a voice that slips or starves differs more, as it does with another block size.
    - A ramp of a voice that does not play yet, and every ramp while a silence closes outputs (`Patch::shut_to` is looked at once a segment), ends the segment as other commands do. Test: `ramps_of_many_voices_within_a_block_sound_as_in_blocks_of_one_frame`.
- Commands need not arrive in time order. A scripted sequence renders identically for any block-size pattern (property test).

## Voices
`StartVoice(Box<VoiceStart>)` carries the complete initial routing, so a voice is heard only as intended from its first sample. Field meanings are in the `VoiceStart` struct docs; the non-obvious semantics:
- **Width.** A start routes 1 to `cue_outputs` cue outputs (the engine sends its patch's count); `crosspoints` is `channels x` that. Only those outputs are rendered and metered, and a patch clears and mixes only the bus rows its voices wrote that segment (`Patch::rows`), so a 128-row mixer costs a stereo show what 2 rows do.
- A `Ramp`/`RampSet` naming a later cue output widens the voice to it. Outputs beyond a start's begin silent (gain 0, no crosspoint): the engine sends a level only for an output that is heard, so a muted or unlisted one stays silent. A start resets only the outputs earlier voices of its pool slot used, in every input row. A patch-routing ramp in a row no voice writes to still advances (`Patch::dirty_rows`).
- `VoiceStart::new` starts with all crosspoints at 0 (silent), cue outputs and master 1.0, patch 0. Set routes with `set_crosspoint`.
- The first source frame plays on sample `at` exactly, so voices started with the same `at` begin on the same output frame.
- `source` is an `rtrb::Consumer<f32>` of interleaved device-rate frames; dropping the producer is the end-of-stream marker.
- A fade-out needs `play_frames` or `slices`. `slices` replaces `play_frames` and `skip_frames` (the table carries its own start).
- `skip_frames`/`play_frames` give mixer-side sample-exact in and out points (AUD-11); the disk thread normally seeks to the in point.
- **A voice at a playback rate** (AUD-13) knows no rate: its source, table and every date are played frames (skill `audio-streaming`).
  - With the pitch kept, what follows a devamp (a loop exit's buffer, or with none the continuation in the ring) begins from a fresh stretcher run, so the voice crossfades from the loop it leaves into it over the link's `blend` (5 ms; `Blend` in `voice.rs`); 0 everywhere else, which keeps every other voice as it was.
    - The loop going on is the rest of the exit buffer the voice is in plus that exit's tail, else the ring's frames after the boundary (the disk stream writes them before it cuts); with no exit the voice copies those into `VoiceStart::held` (sized on the disk side, by `into_voice`) while it waits for the continuation, before the stale frames are skipped. Nothing on the audio thread waits on the worker for it.
  - `fades_at` is the built-in fades' gain at a file frame, shared with the disk thread, which applies them to a gliding voice (one whose rate a Fade cue moves).

**Rejection** (`Event::VoiceRejected`, box returned): `PoolFull`, `DuplicateId` (id already active), `BadChannelCount` (0 or above `max_voice_channels`), `BadRouting` (patch out of range, no cue outputs or more than `cue_outputs`, or crosspoints not `channels x` that), `BadFade` (fade-out without `play_frames`/`slices`), `BadSlices` (table with `play_frames`/`skip_frames`, an empty slice, `Times(0)`, or more than `MAX_SLICES`).

**End** is `Event::VoiceFinished { at, reason }`, `at` = first sample after the voice's last:
- `EndOfStream`: producer dropped and every whole frame consumed.
- `OutPoint`: `play_frames` played, the slice table's last play ended, or a devamp stop.
  - **`EndAt { voice, entry, frames }`** (its cue's end time moved while it plays): entry `entry` becomes the table's last, `frames` long. A voice already past that point (or `frames` 0) ends on its next frame, so a paused one ends on the sample it resumes on.
    - A paused voice keeps its place in entry `entry` when the end moves behind it: a later `EndAt` ahead of it again plays on from there, and only an end still behind on the resume ends it.
    - Only an entry played once changes length and only the last one grows; anything else is ignored. A grown entry needs its disk stream told the same (`StreamHandle::set_end`, skill `audio-streaming`), or the voice underruns at the old end.
    - Truncating the table keeps its memory (nothing freed on the audio thread). The built-in fade-out follows the new end by file position, gliding there over the de-zipper length so the gain never steps (reference `signal-and-curves`, integrated fades).
- `Stopped`: `StopVoice` with `fade.frames == 0` cuts on sample `at`. With a fade the stop gain ramps to 0, finishing at `at + fade.frames`, the first sample where it is exactly 0. Nothing after that is read or counted as underrun.

- **`HushVoice { voice, fade, ring }`** silences a voice for good, and nothing else: it plays on, takes every command and reports its end as if heard (`Voice::hush`). It uses the gain a stop does (`stop`; with `ring`, `release`), so a later stop must go through `Voice::fall`, which neither starts the fade anew nor lengthens it. The fall goes on in a pause; a resume brings nothing back. `VoiceStart::hushed`: silent from its first sample.
- **`StopShow { show, guest }`** cuts every voice of `VoiceStart::show` whose start was *sent* before it (guests' or the others'), also one fading out or only ringing. It is the last command of a hard stop of a whole show. A voice nothing had stopped before is counted (`MixerController::stray_voices`, expected 0). One started on the same sample by a command sent later plays on.
- A stop with no fade, or a `Release` with none, on the sample a voice starts on or resumes on from silence, ends it there: nothing of it is heard or rings.

**Underrun** (source short and not ended): missing frames are silence, counted in `underrun_frames` (`live_underrun_frames` for a live voice); one `Event::Underrun { at }` per episode, at the first missing frame.
- Missing frames are not skipped: the voice resumes where it left off, so fades stay aligned with the audio. The first block read in full after an episode sends `Event::UnderrunEnded { at, frames }`: from `at` the voice plays on `frames` later than planned (a Video cue's picture follows it).

If the event queue is full, `UnderrunEnded` is sent again each block until taken (`Outbox::try_emit`, one drop counted), with what the voice missed since added; one never taken before the voice ends is lost.

## Slip (varispeed)
- `SlipVoice { voice, frames }` adds to what the voice still has to slip (`Voice::slip`, signed: positive plays further into its source than its output counts). A Video cue's sound following a picture paced by its display (skill `video`, display clock) is the only user.
- At most one frame in `SLIP_EVERY` (1000) output frames on average (1000 ppm) at any block size, each slip over a whole segment of at least `SLIP_LEAST_SEGMENT` (64) frames: the segment reads a few frames more (or fewer) than it plays and `Voice::stretch` spreads them over it by straight-line interpolation, first and last frames kept, so the source's position moves on evenly and never steps (pitch moves by at most 1/63 for a 64-frame segment, about 0.1 % for a long one).
  - Credit (`Voice::slip_gap`): the output frames since the last slip, kept to at most `SLIP_EVERY` between segments, less `SLIP_EVERY` for each frame slipped. A segment slips one frame for each `SLIP_EVERY` of credit it ends with, at most `most_slip(len)` (its thousands plus one), never more than asked; so an 8192-frame block slips 8 or 9 frames, not one.
- Only where nothing else in the read moves (`Voice::slip_now`): a whole segment (no stop cuts it), no kept tail, no exit buffer or awaited continuation, the current play has more than the segment left (no loop seam or slice boundary, so no event moves) and the ring holds every frame asked. Otherwise it waits for the next segment. `Voice::input` is `max_block_frames + most_slip(max_block_frames)` frames per channel (`Voice::stride`) for the frames a forward slip reads past the segment.
- Tests: `tests/mixer.rs` `a_slipping_voice_moves_through_its_source_evenly_by_the_frames_asked`, `a_slip_keeps_one_frame_in_a_thousand_at_large_blocks` (4096 and 8192), `a_slip_never_moves_a_loops_seam`; `tests/rt_safety.rs` slips each way.

## Pause and resume
`PauseVoice { voice }` on sample P and `ResumeVoice { voice, new_id }` on sample R keep the voice, its ring and all state. The resumed voice plays what the unpaused one would have, shifted by R - P, and every later event (`VoiceFinished` included) is R - P later. This is tested sample for sample for ring-fed, streamed, resampled, preloaded and looping voices.
- **Position.** On P the voice stops consuming; on R it continues from that frame. The resampler runs on the disk thread ahead of the ring, so a pause cannot disturb it. While paused the disk thread keeps the ring full as usual, so a paused voice never blocks a worker and a pause of any length resumes without underrun.
- **Declick.** The pause fades out over the de-zipper length D (5 ms) on samples P..P+D-1. Those samples play the frames after the pause point, peeked from the ring without consuming (an `rtrb` read chunk dropped without commit leaves the ring unchanged), times a linear 1 to 0 ramp exactly 0 on P+D-1. If fewer than D frames can be peeked (voice end, a pending devamp's boundary, end of a loop exit's buffer, a ring holding less) the tail is that long and still reaches exactly 0 on its last frame.
- The resume fades in over D (linear 0 to 1, exactly 1 on R+D) from frame P. Outside [P, P+D) and [R, R+D) the output equals the unpaused render shifted by R - P.
- The tail's length is measured once, on P. A devamp accepted while the tail sounds does not shorten it: the tail plays on into the frames the ring held on P (the next pass of the loop), past the end of the play the voice will now leave at.
- **Frozen while paused.** Silence after the tail (and any kept tails, see the edge cases), reads nothing, no underrun, no events. Gain ramps, the stop fade and integrated fades freeze; the tail uses the gains the voice had on P. After the resume each ramp completes its remaining frames and a running stop fade ends R - P later.
  - A live voice is the exception: its input does not wait, so past its tails it takes (and drops) the frames its tail peeked, then a block's worth each block (`Voice::drain_live`), and resumes on the input as it is then rather than from its pause point.
- **Edge cases.**
  - A voice paused on its start sample (nothing heard) gets no tail and no fade-in; it plays as if started on R.
  - A resume during the tail (R < P+D) crossfades: the rest of the tail keeps playing while frame P fades in, so for a few ms two nearby stretches overlap.
  - The resume copies the rest of the tail into the voice's kept-tail buffer (`xbuf`, D frames per channel) at the declick gain and integrated fade envelope its own frames have.
  - From then on the kept tail is added to the voice's input one frame per sample and shares only the gains that move and the trims (master, duck, a playlist's rise and fall, stop fade, Trim, each input level `Input(i)`, cue outputs, each output trim `CueOutputTrim(o)`, crosspoints). On those samples the voice's own envelope multiplies its input instead of its gain.
  - Any number of pauses and resumes inside one tail: each resume adds the tail it cuts short to the kept-tail buffer, and a pause leaves the buffer playing (at the frozen gains) beside its new tail. No tail is ever cut, so the output steps by no more than the declick slopes of the tails sounding together (tested on a steady signal: one slope, 1/D, for a single tail).
  - Pause and resume on the same sample before any tail played change nothing audible.
  - Still a cut, by design: a `StopVoice` without a fade on a playing voice, kept tails included.
  - `StartVoice` then `PauseVoice` on one sample pauses the new voice; the reverse order pauses nothing (equal-time commands apply in send order).
- **Re-keying.** The cue engine gives every resumed segment a fresh id, so resume moves the voice from `voice` to `new_id`. Commands for the old id become unknown-voice commands (ignored) and events carry `new_id`.
  - A `new_id` held by another active voice is reported `VoiceRejected { voice: new_id, reason: DuplicateId }`; the voice stays paused under its old id. Resuming as its own id is allowed.
  - The `VoiceStart` (ring and routing) goes back on the return queue exactly once, when the voice ends. The controller keeps no per-id state.
- **Other commands while paused.**
  - `StopVoice`, with or without a fade, after the tail (and every kept tail) is over ends it at once: `VoiceFinished { Stopped }` on the stop's sample. While a tail still sounds, the tail is the stop's fade: the voice ends when the last tail does, `VoiceFinished { Stopped }` on the first sample after it (P+D for a full tail), and a resume sent meanwhile is ignored.
  - `Ramp` applies and is heard from the resume (its de-zipper or fade starts there).
  - A `Ramp` with no fade that comes after a resume from silence (every tail over, its effects silent), before the voice is rendered again, is there at once, as on a voice's start sample (`Voice::hushed`): the cue engine puts the levels moved during the pause there. An effect's value too. While a tail or an echo still sounds it is de-zippered.
  - `Devamp` is accepted as for a playing voice (the disk stream may cut at once). Its answer waits for the resume, which sends exactly one `DevampScheduled { voice: new_id, at }` however many devamps came in while paused.
  - A devamp answered before the pause is not announced again by the resume (its `at` is stale); the cue engine re-sends the pending devamp for the fresh id after the resume and that repeat gets the corrected `at`.
- **Ignored, no event:** pausing an unknown or already-paused voice; resuming a voice that is unknown, not paused, or stopped in its tail (no re-key either).
- **Dating.** A `ResumeVoice` dated earlier than its `PauseVoice` applies first, to a voice not paused yet, and is ignored; the voice then stays paused, silent, under its old id until another resume.

## Voices with effects (`mixer/inserts.rs`)
A voice carries at most one chain (`effects/`, below). Tests: `tests/mixer.rs` from "Effects on voices", `tests/pause.rs` (echoes), `mixer/faults.rs`, `tests/cpu_budget.rs`.
- **Place:** source, integrated fades, hand-over crossfade, declicks, release fade → chain → input levels, crosspoints, outputs, master, duck, a playlist's rise and fall, stop fade, trim. So a file's own fade-out leaves the tail alone, and a Fade cue, a level edit or a Panic moves the tail with the voice.
- **Hand-over:** `VoiceEffects::new` (allocates megabytes: not on the control loop) → `MixerController::admit_effects` (the cost gate) → `VoiceStart::effects` or `EffectCommand::Replace`. The box comes back on the return queue; dropping it gives its cost back. A chain for other channels or another mixer is refused by the mixer as `Faulted`, and the voice plays dry.
- **`EffectCommand`** (`send_effects`, ordered with every other command): `Release`, `Replace`, `Set` (values together, 50 ms each: a Fade sends steps at most 50 ms apart), `SetOn` (bypass).
  - `Replace` crossfades over the de-zipper; one during a crossfade waits for it (latest wins), and values go to the latest chain sent.
  - A voice started with `effects_within` and no chain plays on in silence for so many frames at most, until the first `Replace` (`Voice::waits`): the mixer keeps the bound, whatever the control thread does. It comes in over the de-zipper, into the chain, on its own position; a pause stops the count.
  - `VoiceEffects::follow` names the chain it goes on from (`ChainState`, atomics that chain writes after every segment). The compressors take their reduction from there as the chain comes in, so on the sample when both are in one mixer, a block old at most when not.
  - A new chain starts empty, so a reorder loses the old chain's tail; coming in on a sounding voice its delay lines record from silence up (`Chain::begin_softly`), or their first echo would play back an edge.
- **Endings.** `VoiceFinished` comes where the voice's *sound* ends: its own end, its out point, a devamp stop, or the end of a `Release` fade. Its `VoiceStart` goes back then, and it **rings** (`Voice::ringing`) under its old id: it takes ramps, moves, `Set`, `StopVoice`, and has meters. `EffectEvent::TailEnded` is the end of that; `ringing_voices` / `is_ringing` say who rings, also after a lost event.
  - `StopVoice` is the hard stop (Hard Stop, Panic): its fade is on what is heard and nothing rings after it, on a playing voice (only `VoiceFinished`) as on a ringing one (only `TailEnded`).
  - An end by itself costs at least 50 ms of ringing, also for an EQ: the chain has to be found quiet.
- **How long:** until `Chain::is_quiet`, asked on the chain's own ticks only. A tail still sounding 59 s after the input's end fades out over 0.5 s.
- **Pause:** the declicked sound goes into the chain, then silence: echoes die away at the frozen gains, after which the voice costs nothing (`Inserts::idle`) and a resume resets the chain. A resume before that plays on over them. A stop while echoes sound finishes the voice at once and fades them (the declick at least).
- **Room:** a start leaves `FREE_SLOTS` (8, or a quarter of a small pool) free by fading the oldest tails over the de-zipper. Only a burst of more starts than that cuts a tail short on the sample. `PoolFull` means that every slot plays.
- **Many starts in one block:** with short blocks this, not the effects playing, is what delay and compressor cues cost most. A command finds its voice by `Mixer::names` (`slot_of`), not by looking through the voices, which are kilobytes each: whatever gives a slot another id writes both. `Voice::begin` resets only the inputs and outputs that the slot's last voice had, and copies a fade shape only if there is one.
- **Cost gate:** `EFFECTS_BUDGET` is 30 % of one core per mixer, in millionths of a core, priced per effect by `frame_cost` (measured with every value moving on a 2.1 GHz Xeon; bypassed effects count). The reverb now costs about half of what it did when it was priced; the price stays, as 48 of them took more than a 64-frame block on a slow Intel Mac.
  - At 48 kHz on stereo voices: 48 reverbs, 56 EQs, 21 of EQ + compressor + reverb.
  - Below 48 frames a block the budget shrinks in proportion (two thirds at 32, a third at 16), or as many voices starting on one sample over a full budget of tails make that block late. It follows the longer of the last two callbacks, so a device opened again with another block size has its budget at once (`effects_budget`).
  - Above it `admit_effects` answers `EffectsRefused::Budget`: the cue plays dry and the control thread says so. Admit when the voice starts, not when a cue is primed: an admitted chain holds its share, played or not.
  - Tails do not count: the mixer fades the oldest ones when new effects need their share, so for 5 ms it runs up to twice the budget. `cpu_budget.rs` gates the worst block of both. Effects taken out make nothing give way.
  - In blocks that became shorter the mixer decides nothing by itself: `fit_tails` tells it to hold the tails to the budget (and not to free slots), when the control thread believes the new size, and after every removal sent before (`MixerController::taken_out`), so a tail that fits then rings on.
    - Until that is applied (one turn of the control loop, then at most a block of the old size, as far ahead as a removal may be dated) and faded (5 ms), the effects cost what they did before: up to the whole budget.
    - That plays in blocks of 16: the middle block took 38 to 47 % of its time, 70 % with reverbs alone (`cpu_budget.rs` with the whole budget at 16, a shared 4-core VM). A cue that starts in that moment is admitted by the new budget, but finds the old tails still fading, so its first block may be late.

## Effects on outputs (`mixer/outputs.rs`)
A patch's cue output or device output, or a pair of neighbours, has one chain for all that plays through it (`OutputPlace`: patch, side, pair). Same `Inserts` as a voice's, so crossfades, faults, bypass, following compressors and hand-back are the ones above. Tests: `tests/mixer.rs` from "Effects on outputs", `mixer/faults.rs`, `tests/rt_safety.rs`, `tests/cpu_budget.rs`.
- **Place.** A cue output's: the patch's bus → chain → meter → matrix, so its level, mute and polarity come after. A device output's: what the matrix sends there → chain → its own gain → `dev`. A patch with neither chains nor split outputs (`Patch::is_dressed`) takes the path it always took, bit for bit.
- **Split device outputs.** Muting must silence the tail, so the level, mute and solo of a device output with effects leave the matrix: `SplitOutput` divides the matrix's gains by `gain` and makes that the output's own, on one sample, heard as before. The own gains are the matrix's row after the last cue output (`cue_output == cue_outputs`) for `SetPatchRouting` and `RampPatch`. Split stays until `ClearOutputs`, sent as a slot goes to another patch.
- **Asleep.** The chain goes by its input, not by voices: from the first sample that is not 0 it runs; quiet for as long as it can hold sound, or 60 s after the last sound (faded from 59 s), it sleeps, empty and at no cost. Asked on its own ticks only, so output never depends on the block size. `sounding_patches` tells which patches' chains sound.
- **`SilenceOutputs`** (a Panic, a hard stop of the show, a lost device): what sounds fades with its gain and the chain is emptied at the end, or cut at once with no fade. A voice sent after it that starts on, or moves to, the patch meanwhile shortens the fade to the de-zipper (`revive_outputs`), so it is not faded with the old sound (its first 10 ms are).
  - **After a silence nothing sent before it reaches the chains** (`outputs::Cut`, the one rule): from the sample of a cut, or the end of a fade, they are closed to every voice of that show whose start was *sent* before the silence was (`Voice::sent`, as `StopShow` tells them apart), whatever sample its start, resume, pause or stop is dated. The control thread may date those up to a block later (skill `engine-control`, `Outputs::voice_date`), and a pause's declick outlasts its stop.
    - Such a voice is silent on the cue outputs that reach a chain, itself or through a device output (`Patch::shut_to`, looked at anew each segment); a device output without effects fed by the same cue output loses it too. Other cue outputs keep its declick.
    - A shortened fade closes them at its shortened end, never at the silence's own: what still fades would ring in the emptied chains. Until then (`Closing::hurried`) such voices fade out linearly on those cue outputs, so a device output without effects beside does not click; on those that reach a chain that was at rest, which is not emptied again, they are silent at once. Their other cue outputs keep the panic's fade.
    - One sent after the silence is whole from its first sample. One sent before it that starts in a panic's fade does not shorten the fade.
- **The pool** (`OUTPUT_POOL` places) is given back in `Patch::free_spent` alone: an output that plays dry and rests frees its place, on the sample, played through or not. Whatever may empty a chain has to end there. On a disabled patch, which is not mixed, a replacement or silence is at once, as no fade there would end.
- **`OutputCommand`** (`send_outputs`): `Replace`, `Set`, `SetOn`, as for a voice. A pair made or undone is another place: take the old one out and put the new one in on the same sample. One past the last output, or of the wrong width, is refused as `EffectEvent::OutputFaulted`.
- **Cost:** admitted with `admit_effects`, from the same budget as the voices', held while the chain is there, played through or not; it never makes way for a voice (`make_way` counts it as taken). At most `MAX_OUTPUT_CHAINS` (128) a mixer.
- A non-finite sample from the cues is silenced before the chain, which would be blamed for it.
- A patch reset after a fault keeps its chains, emptied.
- **Gate:** 8 pairs of outputs through all four effects, every value moving, on the worst block at 64 and 32 frames. In blocks of 16 the budget has room for 6.

## Effects (`effects/`)
`Chain` runs up to 8 effects (EQ, compressor with limiter, delay, reverb) in place on a voice's planar channels, with no added delay. `EffectKind::params` lists every parameter's name, range and default. `Chain::new` allocates everything (delay lines up to `MAX_LINE_BYTES`) and reports missing memory; the rest is for the audio thread. Tests: `tests/effects.rs`.
- Parameters step every `TICK_FRAMES` (64) frames of the voice and what is computed from them moves frame by frame between, so output never depends on the block size: per-tick work (coefficients, flushing filter states) never hangs on a block boundary.
- A new delay time, pre-delay or room size moves the read position at a steady speed: the pitch bends, nothing clicks. Emptying a delay line resets its count of written frames; its memory is never cleared on the audio thread.
- A delay line that begins empty in the middle of a sound (an effect switched on, a chain put on a playing voice) rises to its full recording level over 5 ms (`Rise`); at a voice's start it records at once, or the attack's echo would be dulled.
- Work outside the tick covers only the frames asked for: a block cut up by commands runs many short parts.
- A sample that is not finite is silenced in the input, and resets the effect it comes from; `faults` counts both. Output is held to ±16.
- An EQ bell's gain scales what goes into its filter, never what comes out: a filter holds sound, and scaling that on a change of Q or gain is a loud burst. Cut-off frequencies also move no faster than their period allows. Any new filter setting goes through `eq_changes_never_burst`.
- `is_quiet` adds up the delays of the effects in use, and counts afresh when that sum falls (an effect went out, a delay got shorter): a later effect may still hold sound. At its 60 s limit the tail may still sound: the mixer fades it before that.
- The reverb runs one network per pair of channels, so a channel is never heard in another pair.
  - It takes up to a tick of frames through each stage together, at about half the cost of frame by frame, and never more than its shortest line holds (`Reverb::at_once`): a stage reads only what was written before. A shorter line or a new stage must go into that limit.
  - Its delay lines (`Lanes`) lie one after another in memory, not interleaved as the delay's `Ring`: 48 reverbs do not fit the processor's caches, and a read should wait for its own lane only.
- The EQ runs its stages two at a time, the second one frame behind the first (`Svf::run_two`), and the two channels of a pair side by side. It leaves out what is out, and what is flat once it has rung out in every channel.
- The delay takes as many frames together as its line can be read before one of them is written (`Tap::readable`): down to one while a very short time moves.
- The compressor asks for no logarithm under its knee (`Dynamics::untouched`, a safe bound a tick), and for no gain while its level in dB stays the same.

## Reference files
- `references/signal-and-curves.md`: read when touching `gain.rs`, the signal-path formula, routing commands (`Ramp`, `SetPatchRouting`, `RampPatch`, `SnapPatch`, `MoveVoice`, `SetMaster`), de-zipper, ganging, fade curves, integrated fades, or when a core/Swift copy of the curve maths must stay in sync.
- `references/meters-and-budget.md`: read when touching `meter.rs`, `read_*_meters_into`, xrun counting, `offline.rs`, or `tests/cpu_budget.rs` and the CPU gate.
