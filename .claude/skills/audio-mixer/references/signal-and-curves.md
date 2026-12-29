# Signal path, commands, de-zipper, ganging, fades and curves

## Pipeline picture
```
file -> disk thread: decode -> resample to device rate -> ring buffer (about 2 s)
audio thread: voice reads ring -> trims/loops/slices -> integrated fades -> input levels
  -> routing matrix (file ch -> cue outputs -> patch outputs) -> Fade-cue ramps
  -> patch (level, mute, polarity) -> master -> device -> meters (atomics)
```
- Fades are per-voice gain ramps evaluated per sample from a curve id plus start/end gain and sample; no per-sample allocation and no table rebuilds on the audio thread.
- Loops, slices and devamp are resolved on the audio thread from a preloaded slice table (skill `audio-streaming`).
- The mixer sees voices and patch matrices, not documents. Several workspaces share one mixer; the engine maps `(DocId, PatchId)` to patch slots and `VoiceId` to owner (skill `engine-control`).
- A patch matrix's gains are patch master x cue output level x crosspoint x device output level, computed on the control thread (skill `engine-control`, patch slots); a workspace has no global master, so the mixer master stays at unity.
- There is no per-output delay (QLab 5 has none; speaker alignment belongs in a processor or the interface).

## Signal path
Per sample, voice routed through patch P, input channel i, cue output o, device output d:
```
voice_gain   = boosted(master(t), duck(t)) * rise(t) * fall(t) * stop(t) * trim(t) * fade_env(p)
boosted(m,d) = m * d, but no more than max(duck_cap, m) while d > 1
bus_P[o]    += sum_i input[i] * in[i](t) * crosspoint[i][o](t) * (cue_out[o](t) * out_trim[o](t) * voice_gain)
dev[d]       = sum_P sum_o bus_P[o] * patch_P[o][d](t)
out[d]       = dev[d] * global_master(t)
```
- With effects on the voice, `input[i]` is the chain's output and `fade_env(p)` is on what goes into it instead (skill `audio-mixer`, voices with effects).
- `t` is sample time; `p` is the voice's frame position after the skip.
- Each patch's bus is shared by all voices routed through it, so a patch costs nothing per voice. Patches no voice uses in a block are skipped.
- A patch output's level, mute and polarity, its crosspoints and its device outputs' levels and mutes (AUD-07) are all folded into the patch matrix; a device output has no stage of its own in the mixer.
- Silent (constant 0) crosspoints, cue outputs and patch entries are skipped per block, so cost scales with routes in use.

## Commands
| Command | Semantics |
|---|---|
| `Ramp { voice, target, gain, fade }` | ramps one voice gain (`Master`, `Duck`, `DuckCap`, `CueOutput(o)`, `Crosspoint { input, output }`, `Input(i)`, `Trim`, `CueOutputTrim(o)`, `PlaylistRise`, `PlaylistFall`) to `gain` with `fade.curve` over `fade.frames`; `Duck` and `DuckCap` below, the input levels and trims after the table |

**Input levels and trims** (a cue's `input_db`, `trim_db`, `output_trim_db`)
- `Input(i)` scales file channel `i` before every crosspoint of its row; `Trim` scales the whole voice after master, duck and stop fade; `CueOutputTrim(o)` scales output `o` after its `CueOutput` gain. Each is 1.0 at a start unless `VoiceStart::inputs`, `trim` or `output_trims` say otherwise, and at exactly 1.0 and not ramping it costs nothing.
- No Fade cue moves a trim (a shaped ramp naming one moves it linearly, `GainTarget::is_plain`). A Fade cue moves an input level on its own curve as it moves a master (`Voice::own_shape` counts input levels as followers; the input stage and the kept tails read them through `fill_own` and `current_own`). A paused voice's tails are heard through them at their frozen values.
- `CueOutputTrim(o)` never widens the voice. For an output past its width it is set at once (nothing is heard there), kept for a later widening, and reset to 1.0 by the slot's next start.

**PlaylistRise and PlaylistFall** (a playlist that crossfades its cues)
- Two whole-voice gains, 1.0 at every start and kept within 0.0 and 1.0. Two, as a cue can rise and fall at once, and then they multiply. After the chain, so an effect's tail falls with its voice. At exactly 1.0 and not ramping each costs one look, and the sound is bit for bit what it is without them.
- They ramp evenly in amplitude, on the ramp's curve or a `ShapedRamp`'s. Each has a shape slot of its own after the `VOICE_SHAPES` ones (`Voice::ramp_playlist`), so Fade cues never take its curve nor it theirs, and `shapeless_ramps` never counts them.
- They stand still in a pause with every other ramp. A voice that takes over from another starts at 1.0: the engine gives it what the old one had (skill `engine-control`). Not the hand-over crossfade of `VoiceStart`, which is inside the chain.

**Duck and DuckCap** ("duck or boost others")
- `Duck` is a second whole-voice gain, 1.0 at every start. At exactly 1.0 and not ramping it is skipped, so a voice no cue ducks pays nothing for it. It ramps evenly in dB (`DbParam`); the ramp's curve is not read.
- `DuckCap` ramps like any gain (a voice's first cap is set at once; `MAX_GAIN` at every start) and bounds master x duck, per sample, while the duck boosts. It never takes a voice below its own master.
| `SetPatchRouting { patch, cue_output, device_output, gain }` | one patch's cue-output to device-output gain; default is identity in every patch (AUD-07) |
| `RampPatch(Box<PatchRamp>)` | a patch Fade: `(cue output, device output, gain)` entries of one matrix ramp together from where each is, over `frames` on `curve` or the Fade's `FadeShape` in one of the patch's `PATCH_SHAPES` (2) slots (`Patch::own_shape`; all slots taken: `curve`, counted in `shapeless_ramps`). Bad entries and patches are ignored; the box returns. Gains are read through the slots (`current_own`, `fill_own`), so `SetPatchRouting` mid-ramp starts where it is |
| `SnapPatch { patch }` | the matrix takes the gains its routing is ramping to at once. Used for a matrix just given to a patch that nothing plays through, so a cue started on that sample is heard at its level on that patch's outputs only. Unknown patch ignored |
| `MoveVoice { voice, patch }` | moves a playing voice to another patch matrix |
| `SetMaster { gain }` | the mixer's own master. The control loop never sends it (no global master, PB-11) |

**MoveVoice**
- For the de-zipper time the voice plays into both patches, crossfading linearly old to new, so neither set of outputs clicks and the two always add up to the voice.
- A voice not heard yet (moved on its start sample, or paused past its declick tail) moves at once.
- A voice moved while its pause tail still sounds crossfades the tail; the move is over on the first sample after the last tail (`MoveEnded` there), whatever the block sizes, so a later resume plays on the new patch only.
- A move requested during a crossfade waits for it and starts with the next segment rendered (at most a block later; latest wins).
- Ignored for an unknown voice, a patch out of range, or the patch the voice is on.
- Each move taken is counted (out-of-range patch included). `MoveEnded { voice, at, moves }` reports the voice settled on one patch once no crossfade is left: at once for a move with no crossfade, else from the end of the segment its last crossfade ends in, and not while another move waits.

**Gains**
- Gains are linear `f32`. Use `db_to_linear` and `linear_to_db`; -120 dB and below is exactly 0.0.
- Every gain the mixer applies is clamped to +-`MAX_GAIN` (+24 dB, `MAX_GAIN_DB`); NaN counts as 0.0. The show model stops at +12 dB, so the clamp is a safety net.
- A patch-matrix gain carries patch master x output level x crosspoint x device output level, so the clamp applies to their sum in dB: two settings of +12 dB each are heard at +24 dB, four at +24 dB too.
- Commands naming an unknown voice, an out-of-range index, or an input beyond the voice's channel count are ignored.

## De-zipper
- Gain changes without an explicit ramp (`Ramp`/`RampSet` with `fade.frames == 0`, `SetPatchRouting`, `SetMaster`) move linearly over 5 ms (240 frames at 48 kHz), so no change can click. A polarity flip passes through zero.
- Exception: `Ramp`/`RampSet` gain changes scheduled on a voice's start sample take effect immediately, because nothing has been heard yet.
- The core cue engine's level maths (`core/cue_engine/level.rs`, `run.rs`) depends on these two rules: a new ramp starts from the current gain, and a 0-frame ramp is the de-zipper (at once on a voice's start sample, or on a resume from silence).

## Ganging (AUD-08)
- Gangs exist only on the control side. `MixerController::ramp_gang(at, voice, members, delta_db, fade)` moves every member by the same dB offset, keeping relative levels.
- A member at silence stays silent. Results are capped at +24 dB.
- The member ramps go out as one batch, so the gang moves on one sample.
- A Fade cue's gangs (`FadeLevels::gangs`) are for editing its levels only: when it runs, its ramps of ganged outputs go out in one `RampSet` with its other ramps on that voice, so they move on one sample.

## Gain domain and ramp definition (AUD-09, AUD-10)
Fades interpolate linear amplitude. The perceptual shape comes from the curve, so a fade can start or end at true silence (exactly 0.0) with no minus-infinity special case.

A ramp from `a` to `b` over `N` frames starting on sample `S`:
```
gain(S + k) = a + (b - a) * s(k / N)    for 0 <= k <= N, then b
s(t) = f(t)            if b >= a   (rising)
s(t) = 1 - f(1 - t)    if b < a    (falling)
```
- Sample `S` is exactly `a`; sample `S + N` is exactly `b`, so a fade-out to silence is exactly 0.0 there. Values are computed in `f64` and cast to `f32`.
- For the standard curves, a falling ramp is the time-reverse of the matching rising ramp's gain path. A Fade cue's shaped ramp has its own rising and falling sides, which differ when the operator unlocks and edits one.
- A new ramp starts from the gain the old one would have had on its first sample, so interrupting a fade is continuous.
- Each sample is a function of curve id, endpoints and position only. No tables, no allocation.

## Fade cue curves (`fade_shape.rs`)
A Fade cue's curve (rising and falling shapes, audio domain; skill `cue-engine` `fade-levels.md`) reaches the mixer as `CommandKind::ShapedRamp(Box<ShapedRamp>)`: one voice, its gains with their targets, `frames` (> 0) and a `FadeShape` (fixed-size and `Copy`: up to 66 knots a side, the domain and the decibel floor).

The engine sends a Fade cue ramp so (`voices::queued`, `mixer_shape`) unless its curve is a standard one, and merges those of one voice, sample, length and shape into one command (`ramps_together`).
- The voice keeps the curve in one of its `VOICE_SHAPES` (4) slots (`Voice::own_shape`, preallocated at `Voice::new`, cleared at each start): the slot holding an equal curve, else one no gain's ramp follows (master, cue outputs, crosspoints and input levels scanned).
  - Each gain ramps naming that slot (`Ramp::shape`); `Param::fill_own` and `current_own` evaluate it from the voice's slots, two exact evaluations per 64-frame knot interval (`FadeShape::fill`), the samples between by the same operations as `FadeShape::value`, so a value is a pure function of ramp and position whatever the block split.
  - With every slot followed, the gains ramp linearly and `Shared::shapeless_ramps` counts it; the engine logs a rise (`observe.rs`). A paused voice keeps its slots, so a resume follows the same curve.
- `FadeShape::value` is openlab-core's `RampShape::gain` copied operation for operation; `core/tests/level_maths.rs` holds them equal to the bit and `engine/tests/control/real_audio.rs` holds the rendered sound to the core maths for every curve type and domain.
- The box goes back on the return queue. Cost per moving gain: two shape evaluations (a `cos`, `powf`, spline piece with a `sqrt`, or line, and for the decibel domain a `log10` and `powf`) per 64 frames, so thousands of crosspoints on a decibel-domain Fade cost more than on a standard curve, which shares `Shapes`.

## Curves
Each shape `f: [0,1] -> [0,1]` has `f(0) = 0` and `f(1) = 1` exactly and is continuous and monotonic. `t` is clamped to [0,1]; NaN counts as 0. A Fade cue's own curve is above ("Fade cue curves").

| Curve | `f(t)` | `f(0.5)` | Notes |
|---|---|---|---|
| Linear | `t` | 0.5 (-6.0 dB) | |
| EqualPower | `sin(pi t / 2)` | 0.7071 (-3.0 dB) | fade-in squared + fade-out squared = 1 throughout a crossfade |
| SCurve | `(1 - cos(pi t)) / 2` | 0.5 | symmetric; zero slope at both ends |
| Exponential | `e(t) = (exp(kt) - 1) / (exp(k) - 1)`, `k = ln 1000` | 0.03065 (-30.3 dB) | near dB-linear over 60 dB: slow start for fade-in, fast initial drop for fade-out |
| Logarithmic | `1 - e(1 - t)` | 0.96935 | point reflection of Exponential; with an Exponential fade-out gives an amplitude-complementary crossfade |

This table is the single home of the curve formulas. Two copies are tested against it: `core/cue_engine/level.rs` (bit for bit) and `mac/openLab/WaveformView.swift` (the waveform's fade overlay). A formula change updates both.

## Evaluation in `gain.rs` (keep in sync with `ramp_value`)
`ramp_value` and `Curve::shape` evaluate the formula exactly, one `sin`/`cos`/`exp_m1` per call. The mixer evaluates it faster:
- `CurveRamp` computes exact state at ramp positions that are multiples of 64 (`(cos, sin)` for EqualPower and SCurve, `exp` terms for Exponential and Logarithmic), then steps a recurrence frame to frame. Linear multiplies the position by `1/N`.
- Whole stretches between knots are evaluated at once with the curve chosen once per stretch; each frame gets the same operations as a single evaluation, so the bits match.
- A gain (`Param`) keeps only its ends, position and curve, and is `a + (b - a) * s` in `f32`. The curve progress `s` depends only on length, curve, direction and position, so a mixer shares it per stretch in `Shapes` (preallocated block buffers keyed by a hash). A whole-matrix edit or Fade computes one curve per segment however many gains follow it. Many distinct shapes at once are recomputed in turn, never wrongly, because a hit is a pure function of its key.
- `Param::current` gives the bits `fill` writes for its position, so a new ramp starts from what was heard.
- Knots depend only on ramp position, so a value is a pure function of ramp and position: output never depends on how the timeline is cut into blocks, nor on a skip, seek or pause.
- Position 0 is exactly `a`; position `N` and beyond exactly `b`.
- **Bound:** `|mixer gain - ramp_value| <= RAMP_TOLERANCE * max(|a|, |b|)` with `RAMP_TOLERANCE = 1e-6` (-120 dB, the silence floor). The recurrence runs at most 63 steps from an exact knot; the `f32` cast and the `f32` product and sum add the rest, well inside the bound.
- A new evaluator or a changed recurrence must keep the unit and property tests in `gain.rs` passing (every curve, both directions, gains from 0 to +24 dB and negative, lengths from 1 frame to hours at 192 kHz, any block split gives the same bits). Do not loosen the tolerance to pass.

## Integrated fades (AUD-10)
`fade_in` and `fade_out` are a function of the file frame each played frame comes from (`f`, in the frames of the voice's table: `Slice::start` plus the frames into the play; without a table, the frames after the skip), on every pass, as QLab 5's integrated fade envelope (skill `qlab-behaviour` Q980, Q1210). A slice played again, a loop, a devamp's jump or the exit buffer replays the stretch of the fades its file frames have; an underrun does not shift them against the audio.
- Fade-in over `N` frames: `env_in(f) = ramp(0 to 1)` at step `f + in_before - T0`, `T0` the table's first file frame (0 without a table). Its first frame is exactly 0.0, step `N` on exactly 1.0. A frame before the fade-in's start (a negative step, which only a wrong `in_before` could give) is at full level.
- Fade-out over `N` frames: `env_out(f) = ramp(1 to 0)` at step `f + 1 + N - E - out_after`, `E` one past the table's last file frame (the last entry's `start + frames`; `play_frames` without a table), for steps >= 0. File frame `E - 1 - N` is exactly 1.0 and `E - 1` exactly 0.0. A fade-out longer than the plan reaches into the slices before the last, each pass of a loop there falling along the same stretch. Without `play_frames` or slices it is rejected `BadFade`.
- The mixer keeps the read's stretches of consecutive file frames (`Voice::spans`, preallocated for a block plus two: a stretch per seam) and applies each envelope per stretch with the curve evaluators; `envelope_by_stretches_matches_the_per_frame_reference` (proptest in `voice.rs`) holds it to the per-frame formula bit for bit. A pause tail's frames run on into the next play by the same rule (at most one seam in a tail).
- Overlapping fades multiply, and a `Ramp` on the voice master (a Fade cue) multiplies with them.
- **A moved end** (`EndAt` changing `E` on a voice already heard): the fade-out follows the new end, gliding linearly from its level by the old end to its level by the new one over the de-zipper length, or over the frames left if fewer, so the gain never steps and the last frame is still exactly 0.0 (Q1211; `Glide`). An end moved again while that glide is under way glides on from the level the last frame played had (`GlideFrom::Level`), not from the fade by the first move's end.
- **Own shape and lock** (`VoiceStart::envelope`, `FadeEnvelope`; an Audio cue's `fade_shape`). `shape` is a `FadeShape` (a Fade cue's maths, linear domain) followed instead of the curves: the fade-in on its rising side, the fade-out on its falling side, by `FadeShape::apply` (bit-equal to `FadeShape::value`).
  - `in_before` puts the fade-in that far along at the table's first file frame; `out_after` ends the fade-out that far short of silence. With the lock off they place a fade by the file rather than the trims.
- **A voice taking over from another** (a seek, a move to another device or to an edited plan, a Video cue's hand-over) plays the fades of the file frames it plays: the engine gives it `in_before` = its table's first file frame less the file frame the run's fade-in begins on (skill `engine-control`), and its fade-out follows its own table's end.
  - It also rises over `VoiceStart::crossfade` from its first frame (step `p`, frames since its start, on its own curve, never the shape), multiplied after the fade-in and before the fade-out; the voice it replaces stops on the same ramp falling. Both play the same file frames at the same envelope level, so the two sum to the envelope and no take-over steps it.
