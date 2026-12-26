# Auditions (PB-09)

A cue tried on outputs of its own (`settings.audition`) while the show runs. Source: `audition.rs`; decisions: skill `qlab-behaviour` Q1720-Q1731, Q1770-Q1779.

## Two engines
- The show's `CueEngine` holds a second one for the auditions (`auditions`), with its own runs, previews, fades, levels, ducks, tails, random picks, queue and count of work. One cue has a run on each side at most.
- So isolation is by construction: an operation finds only runs of its own engine. An auditioned Stop, Fade, Pause, Reset, duck or "stop others" cannot reach a show cue, nor the other way round, and what a cue starts (continue, follow, group children, Start cue, Devamp's next) plays on its side.
- `start` and `load` take a `Route` (`Show`, or `Audition(outputs)`) from every caller; an engine refuses the other side's (`takes`).
- It sleeps while nothing auditions (no model problems held, no work per call) and wakes with the first audition, taking the problems over from the show's. While awake an edit is followed twice.
- Shared by swapping for the auditions' part of a call (`share`): the patches' live levels and the temporary targets.

## Inputs
- `AuditionGo`, `AuditionGoFrom`, `AuditionStart`, `AuditionPreview` begin one; nothing else does. A hotkey, MIDI, timecode or wall-clock trigger is `Input::Start`: the show's.
- An audition's GO moves the playhead and counts for double-GO protection as a GO does; it auto-loads nothing.
- `split` says who hears an input: feedback by its run id; Panic, Stop All, Pause All, Resume All, Reset All, `DeviceLost` and availability both; the operator's Stop, Pause, Resume, Reset and `PanicCue` on a cue both; a Seek of a cue that is active only as an audition and a Revert of a Fade whose last run was an audition only the auditions; Load, `TriggerReleased` and the rest only the show.
- `Each` is split item by item. A list's own triggers (`StartList`, `ListTriggerReleased`) and an event's brackets are the show's alone: the cue a list starts leaves its audition, and its second trigger, ducks and "stop others" reach no audition.
- `InShow(input)` is the input for the show alone: incoming timecode's Stop, Pause and Resume.
- A second Panic cuts both sides, also when the first came before the audition.

## Where the sides meet
- A cue with a run in the show (paused too) is not started or loaded as an audition: `AuditionInShow`. A group passes over such a child as over one that cannot start; a random group does not pick it.
- An auditioned control or Fade cue aimed at one, or at a group holding one, does nothing to it and says so (`AuditionInShow { by }`).
- A cue started in the show, by anything and also when its run is over at once (`started`), ends its audition (`yield_to_show`): 50 ms fade, or at once if it does not sound. Its Audition Preview goes on.
- A child auditioned on its own while its playlist plays in the show ends alone.
- What an auditioned cue wants of the show's playheads waits in `Side::asks` until the auditions' part of the call is done (`handle_both`): a GoTo's move, and a Start's GO or a Load on a list, whose cue then begins in a further run of the auditions' engine in the same call. Panic, Stop All, Reset All and a lost device drop the waiting starts and loads (`drop_waiting_starts`), Reset All the moves too.
  - Pause All pauses what a waiting start then starts, as it does what the call had started already (`hold_waiting_starts`).
- An auditioned Start of a list is an audition's GO on it if it is armed: none of the list's options, which act on the show (Q1905).
- Arm, Disarm, Target and GoTo act on the show as usual; an auditioned GoTo and an audition's GO also say who moved the playhead (`playhead_move`), so GO goes to that list as after the show's.

## Outputs
- An audition takes the rows as they are when it begins, for all that it starts; a loaded cue those of its load.
- A row's patch or stage that is missing or unusable (`output_problem`): the cue is skipped as one with static problems, keeping its sequence's time, with `AuditionOutputUnusable`; never the cue's own output instead. A cue's own output counts only where the row is `unchanged`. Other problems (no file, no target) refuse it as in the show.
- `none`: it runs, its voice actions carry `none`, and the binary keeps it silent; OSC and MIDI are not sent. Core redirects `SendNetwork` and `SendMidi` itself; Fades and Resets aimed at a patch act only with `patch_cues` `unchanged`.

## What comes out
- Voice and picture actions come wrapped: `Action::Audition { outputs, action }`. A binary that does not unwrap one plays nothing, so a forgotten path is silent, not heard in the house.
- Run ids have bit 62 set (`is_audition_run`), previews bits 62 and 63.
- **The show's answers never tell of an audition**, as the binary drives the show by them (pictures, sounds, timecode): `state`, `cue_states`, `StateChanged`, `is_paused`, `run_of`, `preview_run`, `fade_ramps`, `loaded_offsets`, `panic_end`. An audition's state is `audition_state` and `AuditionStateChanged`.
- Only what a client draws is one state of the two, the audition's while it is active and the show's is not: `shown_state`, `shown_states`, merged last, in `RuntimeChange::from_action` and the snapshot (a change may repeat the state drawn). The MIDI Pause or Resume Selected goes by it, as an operator does by the row. Also for display only: `timers`, `previewing`, `is_tailing`.
- `AuditionChanged` marks a cue that runs or is previewed as an audition, a preview that a panic is fading out too, until it is silent. `audition_runs` lists the auditions' runs with their outputs.
- A cue an auditioned Load cue has loaded shows nothing and stays loaded until it is auditioned, reset, stopped by Stop All or a panic, or started in the show.
- A binary that does not start or load a run says so with `AuditionRefused { why }` (no window for its picture, or as many auditions as there may be): the cue is skipped as for `StartFailed`. The notice is `AuditionRefused`.
- With `AuditionLimit::Card` (the graphics card cannot keep up) it ends a run or preview under way, or its pre-wait, as a lost device does: no continue, follow or next child comes of it. A Fade under way on it, and on nothing else that plays, ends too (`end_fades_of`).
- `audition_output_problems` tells the rows whose chosen patch cannot play, before anything is auditioned there; the binary warns of them while always audition is on.
- A failed audition ends (`AuditionFailed`), is not shown broken or left paused by a lost device, and can be tried again. No played colour, playlist mark or problem is reported for one.
- Live fade preview acts on the show's runs only.
