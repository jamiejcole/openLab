# Effects of playing cues

How the control loop plays cues through their effects (AUD-16). Sources: `control/voices/chains.rs` (what each voice has), `control/chains.rs` (between voices and mixers), `control/chain_builder.rs` (the thread). The mixer's half: skill `audio-mixer`, "Voices with effects". What rings and what a stop cuts: skill `cue-engine`, `references/effects.md`.

## Must not break
- A cue starts on its sample whatever becomes of its effects: not built yet, no room, a fault. It plays dry then, and the last two are said.
- A chain is never built on the control loop, and holds its share of the budget only once its voice starts.
- No command to a voice's effects is dated before the last one sent (`Rack::sent_until`): the steps of a moving value go out up to a block ahead, and one of them would have the last word over an edit, or reach a new chain under an old number.
- Nothing rings that the cue engine or a run does not know: a Panic, a hard stop, a lost device and a closing show reach every voice of `Voices::rings` and `Voices::trails`.
- A show without effects takes the paths it always took (`VoiceRec::rack` is `None`).

## Chains
- **`Rack`** (per voice, `None` for a cue that never had effects): the list as the cue engine has it for the run, each value where it stands or as a `Glide`; the chain that plays (`Fit`: the effects in their order and what each was last told); the one that is to follow (`Next`).
  - Made at the load or start from the model (`rack_up`), handed on to a voice that takes over (`handed_on`), changed by `SetEffects`, `SwitchEffect` and `Ramp` of `LevelParam::Effect`. While a move waits to swap, the voice that sounds is told too (`racked`).
- **Built** on thread `openlab-effects`: after each turn's actions `order_chains` asks for what is missing, voices before primes, in the order they started; the answer is `Inbox::Chain`. Ahead for primed cues, most urgent first, as far as `AHEAD_BYTES` go (the first always), and for loaded ones.
  - A built chain's values may be old by the time it is used: what differs is sent with it (`chain_unsettled`), so an edit of a value never builds one. A chain fits while effects and order are the same.
  - A cold start plays dry for the milliseconds the build takes, then the chain comes in with the mixer's crossfade; mostly that is still on the start's sample.
- **Admitted** in `place_chains`, as the commands go out: with the `StartVoice` it is for, or as `Replace`. A hand-over does not count the chain it takes over from.
  - Refused: `effects_over_budget`; a start plays dry, an edit leaves what played. Not tried again until the list changes or the cue starts again (`Rack::dry`). Not built (memory): `effects_failed`.
- **A device with shorter blocks than before** (`fit_effects`, each wake): once `LOOKS` looks in a row, the device playing on, find what plays over `effects_budget`, the voices started last go dry until the rest fit, with `effects_over_budget`. Several looks, as a host may ask for one short callback.
- **A fault** (`EffectEvent::Faulted`): `effect_fault`, the cue plays on dry, its next start tries again. `health` logs the mixer's count, also when the event was lost.

## Values a Fade moves
The mixer takes 50 ms to a value, so `step_effects` sends each moving one where it is to be 50 ms on (`REACH`), every 20 ms (`STEP`), all voices on the same samples; it arrives at most a step late. A pause sends where it found them, and the glides move on by its length.

## Hand-overs
Where one voice of a run takes over from another (a seek, a rate fade, an edited plan, another device) the old one is `Release`d over the crossfade (`let_go`), not stopped: its effects ring on for what they had, the new voice's chain takes what comes, and together they sound as one (a compressor alone starts anew). Until it is over it follows the run's level ramps and hard stops (`trailing`); its run is the new one (`rekey_rings`).

## Rings and tails
- `VoiceFinished` ends the record and its run (`ActionEnded`, the file's end) as ever. If the voice had a chain it stays as a `Ring`: its id, meters and patch slot are kept, and its device's routing entry (`Outputs::poll_events`).
- `settle_rings` (each wake) goes by the mixers' list of ringing voices, not by `TailEnded`, so a lost event leaves nothing. A voice listed there two wakes running whose end was never reported is ended.
- `DocCx::tails` tells the cue engine, only for runs it knows a tail of (`lets_ring`): `TailBegan` after 0.1 s (an equaliser alone rings 50 ms: no row flickers), `TailEnded` when nothing of the run sounds, also when nothing ever rang. A Video cue's run lasts as long as its picture, so its news waits for that (`Voices::left`).
- `silence_orphans` spares what `lets_ring`; the own sound of such a voice (late after an underrun) is released.
- `end_sounds` releases a Video cue's voice whose run left a tail, and stops held with a sequence hold releases too (`HeldStop::Ringing`).

## Tests
`tests/control/`: `feedback.rs` (endings, lost events, budget, faults), `live_levels.rs` (fades and edits), `seek.rs`, `playback_rate.rs`, `mic.rs`, `devices.rs` (loss, shorter buffer, another device), `shutdown.rs`. `DeviceShow` and `OfflineShow` wait for chains before each block, so a test hears them from the first sample. `real_audio.rs` `effect_clips_to_listen_to` writes clips for the ear.
