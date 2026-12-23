# Effects: tails and stops

What the state machine does about the effects of a cue's sound (AUD-16). Source: `tails.rs`. The model, its limits and its edits: skill `edit-commands`. Nothing in the binary sends the tail events yet: until it does, no cue tails.

## Tails
- A cue whose effects only sound on (a reverb dying away) is not running: its run ended on its file's end or its stop, and with it its time, post-wait, continue and part in its group. So follow-ons, playlists and groups go by the file's end, a start plays it afresh (no second trigger) while the old tail goes on, and nothing of it is in `slots`.
- `tails` holds each by the id of the ended run. It is noted in the call that ends the run, if the run's sound went through an effect that was on at any time (`Given::may_ring`: also one an edit took away since, which may have come too late), so a Panic before the mixer has spoken silences it too.
- The cue shows it only once the mixer says so: `Input::TailBegan` gives `Action::TailChanged { tailing: true }`, `is_tailing(cue)`, `tailing()`. It is no state: it stands beside whatever state the cue has, also of a new run. On the wire it is `cue_state`'s `tailing`.
- `TailEnded` ends it, and so does `ActionFailed` for its run (cut, the cue not broken). Both tail events also stand in for a lost `ActionEnded`. Events for a run that is not noted, or was cut, are stale.
- Nothing waits for the mixer: a tail not ended after `TAIL_LIMIT_SECONDS` (65, just over the mixer's 60) is cut by a deadline of its own (`next_tail_end`, in `next_deadline`).
- `lets_ring(run)`: the binary must not silence the voice of such a run as an orphan (skill `engine-control`, orphaned tails).
- A tail keeps the levels, ducks and effect values its voice had: no edit, limit, duck or Fade reaches it.
- A preview that ends by itself may leave one (`Tail::preview`): never shown, silenced by Panic, any Stop All and `StopPreview`. A stopped preview fades to silence; a Video preview is cut on its end.

## How a stop ends the sound (`StopHow`)
`Action::StopVoice { fade, ring }`: `ring` true lets the effects sound on; false is silence on `at` or at the fade's end, and is also sent for the run of a tail.

| What | Its run | Tails of its earlier runs |
|---|---|---|
| Stop, Stop All, Stop cue, second trigger `Stop`, stop-target-when-done, playlist next / previous | rings | go on |
| the same on a cue already fading out, or one whose main level is at silence | cut | go on (Stop All cuts those fading out) |
| Stop with a fade, fade and stop others | fades to silence, cut there | go on |
| Hard Stop, Hard Stop All, second trigger `HardStop` or `HardStopAndRestart`, a trigger on a cue fading in a panic, Reset, Reset All | cut | cut |
| Panic, a cue's own panic | fades to silence on `E`, cut there | fade to silence on `E` |
| a second panic, `panic_duration` 0 | cut | cut |
| deleted cue, lost device | cut | cut |

- A cue's own panic with nothing of it running acts on what it still sounds, and a second press cuts it. A batch's group and child count as one press, as for runs.
- A file that ends while its cue fades out leaves a tail that fades on and is over at the fade's end.
- Pause is a pause: the cue is `paused`, its echoes dying away are the mixer's and no tail. Resume plays on from the same place. A stop of a paused cue rings.
