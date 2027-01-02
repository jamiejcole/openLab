# A playlist that crossfades (`crossfade.rs`)

`X` is the crossfade's time in samples; a playlist with it off, or with `X` 0, goes through none of this and gives the same actions as ever. QLab's timing is measured (skill `qlab-behaviour`, Q2203 to Q2216).

## What a child does
- State: `Run::blend` (`Blend`), made as the action of a run that `started_in` such a playlist begins; None on every other run. Its dates shift with a pause like the rest of the run's.
- Audio, Mic, Video and Text rise and fall. Right after `StartVoice`, on its sample: `CrossVoice` Rise to Silence, 0 frames; then Rise to Full. Never without the first, or the cue comes in at full level.
- The *join* is `X` before the end of the run's action, never before its start nor before `not_before` (the call its end or `X` last changed in): what plays is never cut, what is left overlaps. No end known: no join, until a "next", a devamp or a length told.
- At the join the child falls (Fall to Silence over what is left) and the next one starts. First and last included: it falls though nothing arrives.
- A side that begins or ends inside the crossfade (`CrossfadeSide` start, end) is one step sent when it is due (`Blend::rise`, `fall`), since a sent one could not be taken back.
- A group's join is made only if it really ends then. When it is due, `join` asks `action_over`: what runs in it, by each run's own end, and what that still starts (`still_to_come`, `turn_of`, `chain_span`), nested groups too.
  - Later than assumed: a new join, `X` before that end, looked at again then. Not known (a run in it paused, being stopped or with no end): no join, the next child starts at its real end. Over sooner: the next one starts there at the latest.
  - One look per date and per edit of the show; no operation inside a group tells the playlist.
- A group of known length (`Blend::ends`, at first from the same sums as below) has a join and no fades. Any other kind, and a group of unknown length, has none: it starts at the join before it and runs its full time.

## Who comes next
- `playlist_next(ahead: Some(cue))` tries the join. `joins` refuses the child itself and a group of unknown length: then the playlist stays with the child ahead and goes on at its end, as without a crossfade.
- With a crossfade a child that would not play (disarmed, static problem, broken) is passed over at once, its pre-wait too, so a join leaves no gap (`arrives`); so is one with a run of its own that a start would replace. Without one it keeps its timing.
- The run that is gone on from has *left* (`Blend::left`): the playlist no longer waits for it. Its end is fixed where it falls silent, whatever its voice tells later, and never carries the playlist on (`child_action_done` is not called). If its voice has more to play (`cut`) a `StopVoice` ends it there; its effects end with it, no tail.
- A child that still leaves when its turn comes again in the playlist's own course (`Step::Join`, `Over`) is not cut (`still_falls`): the child ahead stays at full level until that fall is over, then falls for what it has left.
  - With nothing ahead (it failed or is over) the leaving one is marked (`Blend::again`, `Turn::Again`): its end starts it again. Stopped, it ends the list; moved on by hand meanwhile, the mark counts for nothing.
  - A leaving one whose end nobody knows (paused by itself) is cut, so the wait always has an end.
  - By hand (`Step::ByHand`) it is cut and started afresh at once. More than 8 leaving: the oldest is cut.

## By hand (`playlist_skip`, `leave`)

- Asked for by a second trigger, or by itself as `Input::PlaylistSkip` (OSC `playlist/next`, `previous`): that one is ignored on a playlist that is broken or panicking (`skip_asked`), and goes to the audition of one that only auditions. A stop sent after it calls it off (`may_start`).
- A child told by itself (`Input::PlaylistGo`, OSC `playlist/currentCue`; `playlist_go`): the same crossfade from the current child, but with no crossfade that child plays on. A paused playlist stops it and resumes on the new one.
- `playlist_go` on a stopped or loaded playlist starts it without its pre-wait, `GroupRun::begin` naming the child.
  - `child_to_play` asks all that could keep the child from starting before anything is done, and `Step::Told` never goes past it to the next child. The binary asks the same (`takes_child`) and answers an error.
- A paused playlist moved by hand owes nothing on its resume any more: `resume_moved` clears `advance` and `pending` (its child stopped meanwhile) first.
- `current_in_playlist`: the child the pass waits on (before a start, the loaded one), kept by `sync_playlist_marks`.
- Next and previous: the current child goes down over `X`, or what it has left if less, from where it is; one still rising is held there first (Rise to Here on the same sample). One that falls already goes on falling. What cannot fall (a wait, a group, a pre-wait) stops at once.
- Previous on the first child, no loop: it falls, nothing arrives and the playlist ends stopped (`GroupRun::cut_short`), so nothing follows it. Next past the last: it falls and the playlist completes.
- The child that arrived is stopped while another falls: `cut_short` too. The leaving one stopped: nothing else changes. A later "next" that starts a child clears `cut_short`.
- A paused playlist moves on as without a crossfade: nothing sounds that could fall.

## When things move
- Pause, resume, seek, a move to another device: no gain is sent again, the binary keeps both with the run.
- The end of a child that falls with nothing in its place changes (a seek, an edit): it looks again (`look_again`), falls for the new end, or comes back (Fall to Full) until that is near. No end known for a quarter of a second counts as far away.
- An edit of the crossfade acts from the next join; one that would be past comes now. Turned off: up at once, no join. A fall under way goes on.
- Panic, stops and their fades multiply with both gains in the mixer; the engine does nothing for them here.

## Lengths
- `turn_of` gives a child's span and the step to the next one's start (span less `X` where it overlaps); `pass_of` adds them up. Everything that needs a playlist's length uses them: `playlist_spent`, `child_at`, `action_span` (nested playlists, too short for `X`, timers), a halted playlist's follow. A child that is passed over counts 0.
- A load into an overlap starts the one that ends first; its join is past, so the next comes at once.

## What is told
- `CrossfadeChanged { cue, out }` and `is_crossfading_out`: only the child that falls, the last one too, never the one arriving, nor a group. No `out: false` as it ends: its state says that.
- Tests: `tests/cue_engine/groups.rs` from "blended"; `cue_engine_prop.rs` `a_crossfading_playlist_runs_its_course` (against times worked out anew, with moves inside a nested playlist) and `crossfading_playlists_keep_the_rules`; heard: `engine/tests/control/timing.rs`.
