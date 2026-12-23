# Effects: tails, stops, Fades and live edits

What the state machine does about the effects of a cue's sound (AUD-16). Sources: `tails.rs`, `effects.rs`. The model, its limits and its edits: skill `edit-commands`. Nothing in the binary sends the tail events or carries out the effect actions yet: until it does, no cue tails and no Fade is heard on an effect.

## Tails
- A cue whose effects only sound on (a reverb dying away) is not running: its run ended on its file's end or its stop, and with it its time, post-wait, continue and part in its group. So follow-ons, playlists and groups go by the file's end, a start plays it afresh (no second trigger) while the old tail goes on, and nothing of it is in `slots`.
- `tails` holds each by the id of the ended run. It is noted in the call that ends the run, if the run's sound went through an effect that was on at any time (`Given::may_ring`: also one an edit took away since, which may have come too late), so a Panic before the mixer has spoken silences it too.
- The cue shows it only once the mixer says so: `Input::TailBegan` gives `Action::TailChanged { tailing: true }`, `is_tailing(cue)`, `tailing()`. It is no state: it stands beside whatever state the cue has, also of a new run. On the wire it is `cue_state`'s `tailing`.
- `TailEnded` ends it, and so does `ActionFailed` for its run (cut, the cue not broken). Both tail events also stand in for a lost `ActionEnded`. Events for a run that is not noted, or was cut, are stale.
- Nothing waits for the mixer: a tail not ended after `TAIL_LIMIT_SECONDS` (65, just over the mixer's 60) is cut by a deadline of its own (`next_tail_end`, in `next_deadline`).
- `lets_ring(run)`: the binary must not silence the voice of such a run as an orphan (skill `engine-control`, orphaned tails).
- A tail keeps the levels, ducks and effect values its voice had: no edit, limit, duck or Fade reaches it.
- A preview that ends by itself may leave one (`Tail::preview`): never shown, silenced by Panic, any Stop All and `StopPreview` (of a group: those of every cue in it). One whose file ends while a panic fades it out leaves a tail that fades on with the panic, which a second press cuts. A stopped preview fades to silence; a Video preview is cut on its end.

## How a stop ends the sound (`StopHow`)
`Action::StopVoice { fade, ring }`: `ring` true lets the effects sound on; false is silence on `at` or at the fade's end, and is also sent for the run of a tail.

| What | Its run | Tails of its earlier runs |
|---|---|---|
| Stop, Stop All, Stop cue, second trigger `Stop`, stop-target-when-done, playlist next / previous | rings | go on |
| the same on a cue already fading out, or one whose main level is at silence | cut | go on (Stop All cuts those fading out) |
| Stop with a fade, fade and stop others | fades to silence, cut there (paused: cut) | go on |
| Hard Stop, Hard Stop All, second trigger `HardStop` or `HardStopAndRestart`, a trigger on a cue fading in a panic, Reset, Reset All | cut | cut |
| Panic, a cue's own panic | fades to silence on `E`, cut there | fade to silence on `E` |
| a second panic, `panic_duration` 0 | cut | cut |
| deleted cue, lost device | cut | cut |

- A cue's own panic with nothing of it running acts on what it still sounds, and a second press cuts it. A batch's group and child count as one press, as for runs.
- A file that ends while its cue fades out leaves a tail that fades on and is over at the fade's end.
- Pause is a pause: the cue is `paused`, its echoes dying away are the mixer's and no tail. Resume plays on from the same place. A stop of a paused cue rings.

## Fade cues on effects
- An effect ticked in the Fade (`on`) moves that effect of the Fade's own target to the Fade's values, found by id and kind. Each parameter is a level of the target's run, `LevelParam::Effect { effect, param }` (`param`: its catalogue key; a switch is 0 or 1), sent as a `Ramp`. So takeover by another Fade, pause, resume, stop, a re-timed duration, revert, `fading`, seeks and device moves are the levels' own code (`fade-levels.md`).
- A number glides from where it is over the duration on the Fade's curve, evenly in its own unit. A switch, or one of a few values, cannot glide: it is set on the first sample. A value already where the Fade wants it and held by no Fade is not touched.
- The values are absolute in either mode. The target's own tick is never changed: an effect that is off is moved unheard and is there when it is ticked. A Fade of a Group moves no effect inside it.
- The live fade preview (`fade-levels.md`) does not follow a Fade's effects.
- Problems: nothing ticked and nothing else to fade is `nothing_to_fade`; a ticked effect the target (Audio, Mic, Video) does not have is `effect_missing { effect }`, whatever else is set. For a target that cannot have effects the ticks count for nothing. One openLab lacks can be ticked but moves nothing.

## Edits while it plays (`follow_effect_edits`)
- Compared once per started voice after a model change, with what the voice was given (`Given::effects`), after the level edits. Loaded, pre-waiting and idle cues, previews and tails are not followed.
- A value: a `Ramp` over the 10 ms edit ramp (a switch: 0 frames). A tick: `SwitchEffect`. An effect added, removed, moved or replaced: `SetEffects` with the whole list, then where Fades hold or move the values that stay (`regive`: the rest of a move goes as a ramp of its own, and the engine's level becomes that ramp, as on a seek or a device move, so a later hold is where the voice is).
- An edited value a Fade holds or moves is taken over and ends that Fade at once, as an edited level does (`fade-levels.md` "The edit wins over a Fade"); its other values stay where they are. A tick or a move ends no Fade.
- An effect removed under a running Fade leaves it: the Fade goes on with the rest to its end and still stops its target then; it shows its problem once its run is over. Put back (an undo), the effect has its own values and is nobody's.
