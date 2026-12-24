# Effects: tails, stops, Fades and live edits

What the state machine does about the effects of a cue's sound (AUD-16) and picture (VID-10). Sources: `tails.rs`, `effects.rs`. The model, its limits and its edits: skill `edit-commands`. The binary's half: skill `engine-control`, `references/effects.md` for a sound's, skill `video`, `references/effects.md` for a picture's. Tails and stops are of the sound alone.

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

- The effects on a patch's outputs are not the state machine's: the binary silences them with a Panic, Hard Stop All and Reset All (skill `engine-control`, `references/effects.md`).
- A cue's own panic with nothing of it running acts on what it still sounds, and a second press cuts it: judged by what the show sounds, and only with none of that by what a preview does. A batch's group and child count as one press, as for runs.
- A file that ends while its cue fades out leaves a tail that fades on and is over at the fade's end.
- Pause is a pause: the cue is `paused`, its echoes dying away are the mixer's and no tail. Resume plays on from the same place. A stop of a paused cue rings.

## Fade cues on effects
- One path for both sorts (`effect_moves`, `RunEffects`): `effects` of the Fade are looked up in the target's sound, `picture_effects` in its picture, by id and kind. `Effect::faded` says what an entry moves: nothing with `on` false; every parameter of a sound's effect; of a picture's only the numbers ticked (a choice has no tick, so it is left as it is).
- Each parameter is a level of the target's run, `LevelParam::Effect { effect, kind, param }` (`param`: its catalogue key; a switch is 0 or 1), sent as a `Ramp`. `kind` tells the sound's (mixer) from the picture's (stage host): ids are unique within a list only, and both lists of a Video cue may use one. So takeover by another Fade, pause, resume, stop, a re-timed duration, revert, `fading`, seeks and device moves are the levels' own code (`fade-levels.md`).
- A number glides from where it is over the duration on the Fade's curve, evenly in its own unit. A switch, or one of a few values, cannot glide: it is set on the first sample. A value already where the Fade wants it and held by no Fade is not touched.
- A sound's values are absolute in either mode. A picture's number in a relative Fade has the Fade's signed amount added to where it is on the ramp's first sample (Q1750). From and to are held within the catalogue's range (`within`).
- What a Fade may hold for a picture's number is one range in both modes (`ParamSpec::nearest_faded`, by `Effects::repair`, so on load and in every command): from the lower of the range's start and minus its width, to the higher of its end and its width. So a change of mode loses no number; the hold to the range is at the run.
- An editor offers the catalogue range in absolute mode and minus to plus its width in relative, shows a number left from the other mode as it is, and starts a new relative amount at 0 (the catalogue's default is a value, not an amount).
- The target's own tick is never changed: an effect that is off is moved unheard and is there when it is ticked. A Fade of a Group moves no effect inside it.
- The live fade preview (`fade-levels.md`) does not follow a Fade's effects.
- Problems: nothing ticked and nothing else to fade is `nothing_to_fade`; a ticked effect the target (sound: Audio, Mic, Video; picture: Video, Text) does not have is `effect_missing { list, effect }`, whatever else is set. For a target that cannot have that sort the ticks count for nothing. One openLab lacks can be ticked but moves nothing.

## Edits while it plays (`follow_effect_edits`)
- Both lists are compared once per started voice after a model change with what the run was given (`Run::effects`), after the level edits, whether or not a Fade has touched them. (Geometry differs: an untouched value of it is the binary's to follow.) Loaded, pre-waiting and idle cues, previews and tails are not followed.
- A value: a `Ramp` over the 10 ms edit ramp (a switch or a choice: 0 frames). A tick: `SwitchEffect`. An effect added, removed, moved or replaced: `SetEffects` with the whole list (`list`: sound or picture), which puts an end to every ramp sent before for that list's effects, then where Fades hold or move the values that stay (`regive`: the rest of a move goes as a ramp of its own, and the engine's level becomes that ramp, as on a seek or a device move, so a later hold is where the voice is).
- An edited value a Fade holds or moves is taken over and ends that Fade at once, as an edited level does (`fade-levels.md` "The edit wins over a Fade"); its levels and sound effects stay where they are, and what it moves of the picture, effects included, goes on to its end (`LevelParam::is_drawn`). A tick or a move ends no Fade.
- An effect removed under a running Fade leaves it: the Fade goes on with the rest to its end and still stops its target then; it shows its problem once its run is over. Put back (an undo), the effect has its own values and is nobody's.
