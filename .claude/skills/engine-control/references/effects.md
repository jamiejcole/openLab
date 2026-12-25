# Effects of playing cues

How the control loop plays cues through their effects (AUD-16). Sources: `control/voices/chains.rs` (what each voice has), `control/chains.rs` (between voices and mixers), `control/chain_builder.rs` (the thread). The mixer's half: skill `audio-mixer`, "Voices with effects". What rings and what a stop cuts: skill `cue-engine`, `references/effects.md`.

## Must not break
- A cue starts on its sample whatever becomes of its effects: not built yet, no room, a fault. It plays dry then, and that is said; for a chain not built yet it is first silent for a moment (below), never dry unsaid.
- A chain is never built on the control loop, and holds its share of the budget only once its voice starts.
- No command to a voice's effects is dated before the last one sent (`Rack::sent_until`): the steps of a moving value go out up to a block ahead, and one of them would have the last word over an edit, or reach a new chain under an old number.
- Nothing rings that the cue engine or a run does not know: a Panic, a hard stop, a lost device and a closing show reach every voice of `Voices::rings` and `Voices::trails`.
- A show without effects takes the paths it always took (`VoiceRec::rack` is `None`).

## Chains
- **`Rack`** (per voice, `None` for a cue that never had effects): the list as the cue engine has it for the run, each value where it stands or as a `Glide`; the chain that plays (`Fit`: the effects in their order and what each was last told); the one that is to follow (`Next`).
  - Made at the load or start from the model (`rack_up`), handed on to a voice that takes over (`handed_on`), changed by `SetEffects`, `SwitchEffect` and `Ramp` of `LevelParam::Effect`. While a move waits to swap, the voice that sounds is told too (`racked`).
- **Built** on thread `openlab-effects`: after each turn's actions `order_chains` asks for what is missing, voices before primes, in the order they started; the answer is `Inbox::Chain`.
  - Ahead: for loaded cues, and as a **spare** (`Voices::spares`) for each cue that may start: those with effects near a playhead, with a hotkey or in a cart (Mic cues too, once their input is open), then those that play, for a restart, the latest first; as far as `AHEAD_BYTES` go (the first always). A start, a load or a preview takes the spare, and the next priming pass makes another.
  - A built chain's values may be old by the time it is used: what differs is sent with it (`chain_unsettled`), so an edit of a value never builds one. A chain fits while effects and order are the same.
  - A started voice's chain goes first, also one already queued as a spare (`Order::Hurry`).
- **Late** (a cold start: a cue nobody expected, or many at once): the voice starts on its sample and the mixer holds it silent (`VoiceStart::effects_within`) until the chain is there, then it comes in where it is, through it, over 5 ms.
  - At most `WAIT` (50 ms) and one block: more than building a full budget of chains takes, and as late as a sound may come before it is heard as late. The block is there because a chain just built reaches the mixer with the next one.
  - Past that it is heard dry, with `effects_late`; the chain still crossfades in when it is there. A failed or refused build, or a list edited to nothing, ends the wait at once. Effects that are all off are not waited for.
  - A voice no longer than that wait plays dry at once, with `effects_late`, rather than not at all. One that plays to its end still waiting is told of too.
  - Nothing is moved in time: position, length, continues, the rest of a group and a Video cue's picture are as they would have been, so all stays in step. What is lost is the sound of that moment.
  - A voice that takes over from one that sounds (seek, rate, plan, device) is not started before its chain is there (`Rack::is_due`): the old one plays on, as for a stream not filled yet, with the same limits.
- **Admitted** in `place_chains`, as the commands go out: with the `StartVoice` it is for, or as `Replace`. A hand-over does not count the chain it takes over from.
  - Refused: `effects_over_budget`; a start plays dry, an edit leaves what played. Not tried again until the list changes or the cue starts again (`Rack::dry`). Not built (memory), or for a rate the device no longer has: `effects_failed`.
- **A device with shorter blocks than before**: one rule for the chains of cues and of outputs (`fit_effects_on`). Over `effects_budget`, the voices started last go dry until the rest fit, then the outputs, the last put in first, with `effects_over_budget`.
  - At once as a device opens or reopens (`refit`, on `Opened`, `Restored` and `Reconfigured`): the mixer is told the stream's block (`expect_blocks`), so what was admitted at 512 frames is judged at 16 before the control loop's next wake.
  - The auditions' are weighed after the show's, against what those leave free: they lose theirs first, and never cost the show any. They play on dry as cues do.
  - What only rings goes after them, where it does not fit beside what is left: `fit_tails`, sent last (skill `audio-mixer`, cost gate). When only tails are past the budget they are given the same `LOOKS`, counted apart. Those of auditions go so as a device opens alone: at other times they give way to auditions only.
  - Each wake too (`fit_effects`), for a device whose callbacks are shorter than it said: after `LOOKS` looks in a row, the device playing on, as a host may ask for one short callback.
- **A fault** (`EffectEvent::Faulted`): `effect_fault`, the cue plays on dry, its next start tries again. `health` logs the mixer's count, also when the event was lost.

## Outputs of patches (`control/output_chains.rs`)
The effects on a patch's cue outputs and device outputs: one chain each, or one a pair, on the mixer of the slot's device. The mixer's half: skill `audio-mixer`, "Effects on outputs"; the split of a device output's level: reference `patch-slots`.
- **Everything follows from `sync_output_chains`**, at the end of every `sync_patches`: it compares what each slot's outputs should have (`wanted`) with the entries it holds, keyed by device output, slot, side and pairing. So an edit, undo, paste, resize or device change needs nothing of its own. A show with none returns at once.
- An entry holds a `Rack`, as a voice does: values and ticks go to the chain that plays, another order or list is a new chain, built on `openlab-effects` ahead of those built for primes. Until it is there what played plays on, its values untouched (`is_ordered`).
- **Another pairing** is another place: the old entry is `leaving` and goes on the sample the new one comes in (`overlap`), its budget counted as free.
- **Slots:** a retired slot follows its patch's effects too; one whose patch is gone, or whose device is away, keeps what it has. A slot whose outputs sound is in use (`busy_slots`), so a removed or resized patch rings out before its slot is freed. A freed slot's chains go; a slot handed out is cleared (`ClearOutputs`).
- **Not heard** (`Trouble`): no room, not built, a fault. Told once and kept in `warnings` with the patch (`output_chain_warnings`). No room is tried again at each sync and `refit`; the others when the effects are edited.
- **Silenced:** `silence_with`, after `feed` carried out a Panic (over its fade), a second one, Hard Stop All or Reset All. It names the show, so the mixer keeps all that was sent before it out of the emptied chains, however late its own stops are dated (skill `audio-mixer`, `Cut`). The cue engine knows nothing of these chains. `cut_output_chains` on a device's loss and as it is parked, or it would come back ringing.
- Tests: `tests/control/output_effects.rs`.

## Values a Fade moves
The mixer takes 50 ms to a value, so `step_effects` sends each moving one where it is to be 50 ms on (`REACH`), every 20 ms (`STEP`), all voices on the same samples; it arrives at most a step late. A pause sends where it found them. A Fade does not wait for it: on the resume the cue engine gives each value a Fade moved meanwhile (`regive_levels`), at once if the voice and its effects had gone silent.

## Hand-overs
Where one voice of a run takes over from another (a seek, a rate fade, an edited plan, another device) the old one is `Release`d over the crossfade (`let_go`), not stopped: its effects ring on for what they had, the new voice's chain takes what comes, and together they sound as one. Until it is over it follows the run's level ramps and hard stops (`trailing`), as does a voice fading out in a stop that came while a move still waited to take over from it; its run is the new one (`rekey_rings`).

A compressor or limiter goes on from the gain reduction it had (`Fit::places_in`, `VoiceEffects::follow`), also in a chain an edit puts in place of another: afresh, it would let the sound through at full level for its attack.

## Rings and tails
- `VoiceFinished` ends the record and its run (`ActionEnded`, the file's end) as ever. If the voice had a chain it stays as a `Ring`: its id, meters and patch slot are kept, and its device's routing entry (`Outputs::poll_events`).
- `settle_rings` (each wake) goes by the mixers' list of ringing voices, not by `TailEnded`, so a lost event leaves nothing. A voice listed there two wakes running whose end was never reported is ended.
- `DocCx::tails` tells the cue engine, only for runs it knows a tail of (`lets_ring`): `TailBegan` after 0.1 s (an equaliser alone rings 50 ms: no row flickers), `TailEnded` when nothing of the run sounds, also when nothing ever rang. A Video cue's run lasts as long as its picture, so its news waits for that (`Voices::left`).
- `silence_orphans` spares what `lets_ring`; the own sound of such a voice (late after an underrun) is released.
- `end_sounds` releases a Video cue's voice whose run left a tail, and stops held with a sequence hold releases too (`HeldStop::Ringing`).

## Tests
`tests/control/`: `feedback.rs` (endings, lost events, budget, faults), `live_levels.rs` (fades and edits), `seek.rs`, `playback_rate.rs`, `mic.rs`, `devices.rs` (loss, shorter buffer, another device), `shutdown.rs`. `DeviceShow` and `OfflineShow` wait for chains before each block, so a test hears them from the first sample; `Control::hold_chains` keeps them from being built, for a test of a late one. `real_audio.rs` `effect_clips_to_listen_to` writes clips for the ear.
