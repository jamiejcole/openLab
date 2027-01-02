---
name: cue-engine
description: "Load when changing or reviewing the cue state machine in engine/crates/core/src/cue_engine/: timing, states, chains, groups, GO, playhead, second trigger, level edits, fades, effects, tails, panic, Stop/Reset All, preview, audition, broken cues, display_name, cues_with_hotkey, wall_clock.rs."
---

# Cue engine (`openlab-core::cue_engine`)

Pure, deterministic core: `CueEngine::handle(&workspace, input, now) -> Vec<Action>` plus `next_deadline()`. It decides what runs when; the binary turns `Action`s into mixer/disk/OSC commands (skill `engine-control`) and feeds `Input`s back. QLab decisions: skill `qlab-behaviour`.

## Must not break
- A second trigger on an active cue starts nothing twice; a paused cue resumes.
- A paused show starts nothing. Every end or failure that would start a cue while paused is held until the resume.
- A zero-wait cycle can never hang a call, hold a GO for more than some quarter of a second, or go on at later ticks; a GO that waits never starts another cue than it would have, had all been done at once.
- A caught fault never reaches other cues: a cue breaks, its group goes on (rule 2).
- Commands for one voice never go back in time; committed deadlines cannot be withdrawn.
- A level edit or a nudged fader never cuts sound (takeover completes a Fade but does not stop its target).
- Panic ends every voice on one sample `E`; nothing scheduled fires after it, and no effect rings on.
- A cue whose effects only sound on is not running: nothing waits for it, and a lost mixer report never leaves it ringing (`references/effects.md`).
- An audition never sounds in the show, and neither side acts on a cue of the other (`references/audition.md`).
- Core stays pure: no threads, clocks, files, sockets. Time and randomness (seeded SplitMix64) come in.
- A missed model-change signal costs a late edit, never a lost start or a lost GO.

## Shape
- `EngineConfig::new(sample_rate, lookahead, seed)`: checked, rate 1..=384000 Hz, lookahead at most one second of samples.
- Same workspace, inputs, times and seed always give the same actions in the same order (all maps ordered). Tests pass a fixed seed; the binary seeds from OS entropy.
- `handle` gets the current workspace every call. Order inside a call: follow edits since the last call, carry out due deadlines, apply the input, carry out deadlines again, then what waits (below).
- Whole-workspace work (stop deleted cues, move playheads, rebuild problems) happens only on the first call after `model_changed()` (see `references/broken-and-edits.md`).
- One engine per open workspace. A new engine needs one `handle(ws, Tick, now)` so the playheads are reported.
- Queries are `pub fn`s in `cue_engine/mod.rs`: read them there.
- `Slots` (`slots.rs`) holds the runtimes with an index of them (`slot_index.rs`): deadlines in order, the runs of each group, groups with a run, how many are loaded. No call looks at every running cue for these.
  - A runtime is changed only through `Slots`' methods, which note the one touched; `CueEngine::runs_match` compares the index with a look at every run, and the property tests ask it after every call. A new fact of a run that each call needs goes into `SlotFacts`, not into a scan.
  - What acts on everything (Pause All, Stop All, a panic) goes over `under_way`, the cues with a runtime in tree order, and allocates nothing for the others; so do the problem queries a snapshot asks.
  - `MarksNear` (`playlist_mark.rs`) keeps the playlists whose mark can change with no state change; `sync_ducks` looks only at the voices changed in the moment (`Slots::news`, which a moment ends with taking) while no duck has begun or ended and nothing was edited.
  - The same notes, in order and counted (`Slots::changes`, `work`), are what `repeats.rs` and `queue.rs` go by; they are of one call.
- **Shown lengths** (`shown.rs`): a group's length in the cue list and a playlist child's time to the next one, for display only (rows Q2225, Q2226). Playback never reads them; keep them apart from `span_of` (they share only `Pass` and `step_of`).
  - The binary takes the changed values after `handle` (`take_shown_times`); a flag check when nothing a length goes by changed: an edit (from `sync_problems`), a cue's problems or arming, a file's length. Each group touched and around it is worked out once. Never work one out per progress report.
  - A group's progress `remaining` is `shown_left` (in `timers` and for a loaded group), never the run's end: report only. `timers` gives none for a timeline that only a disarmed child makes that long (`shown_stalled`). A playlist child's post-wait count is the client's, from the child's item (`docs/protocol.md`).
  - Kept values equal `shown_times_afresh` (property in `tests/cue_engine/incremental.rs`). Something new a length goes by must add its cue to `shown.dirty`.
- `Action::Warning(EngineWarning)` never stops anything; variants are structured for UI localisation.

## Rule 1: second trigger
- Start, GO or a continue on an active cue (pre-waiting, running, post-waiting, fading, stopping) does nothing by default: no restart, no voice action, timers untouched, `TriggerIgnored { cue, state }`. GO still counts and moves the playhead.
- A trigger on a paused cue resumes it, whatever its `second_trigger` option. Options and release: `references/timing.md` "Second trigger".

## Rule 2: break vs auto-continue vs auto-follow (single home)
- Auto-continue does not depend on success. A cue that breaks keeps its auto-continue on the original schedule (action start + post-wait), also if it breaks in its pre-wait (action skipped, timing kept).
- Auto-follow needs a clean end. A cue that breaks at run time after its voice played audio (`ActionFailed`) never fires its auto-follow.
- A cue with static problems is skipped like a disarmed cue, so its auto-follow fires at its action start.
- A disarmed cue with `skip_if_disarmed` is not skipped but absent: no run, no timing, no continue of its own; chains, GO and groups go to the next cue that is there (`references/groups-playhead.md` "Skip if disarmed").
- A cue whose voice fails before any audio (`StartFailed`) was only skipped: its auto-follow fires on the failure sample. It reports `broken` while the continue is pending; Stop or Reset cancels it. Its voice is released at once.
- Applies to single cues and to children of timeline, random and start-first groups. A group whose run saw a child break at run time does not auto-follow; its auto-continue still fires.
- A playlist whose current child breaks while playing halts and keeps the group's auto-follow instead (`references/groups-playhead.md`). A broken child met by a playlist is skipped and the group still follows out.
- `device_lost` ends the run as a stop, with no continues at all (`references/panic-transport.md`). A cue that played or waited is then shown `paused` but owns nothing (`Slot::Lost`, `references/timing.md` Broken state).

## Paused show starts nothing (single home)
- Failure while paused (`ActionFailed`/`StartFailed`, not `device_lost`): the voice is lost at once; a skipped cue's auto-follow and a playlist's next child are held to the resume. A Devamp's next cue is cancelled, not held.
- Clean end dated at or before the pause: a cue's auto-follow (when it would start a sibling), a Devamp's next cue and a runless playlist's next child are held; the cue shows `paused`, never broken.
- A held end is carried out on the resume sample (Resume, Resume All, or a trigger that resumes it) against the workspace as it is then.
- Stop, Reset, Panic and Stop All cancel the hold. Other feedback while paused only sets lengths or is stale.
- A group whose last child leaves while paused ends on the resume; a running playlist moves on at the resume.
- A failed playlist child shows `paused` until that resume, then `broken`; any other cue that failed while paused shows `broken` at once, a stopped one too.
- Matching rules and the end-vs-pause tie: `references/timing.md` "Feedback".

## Work, waiting and cycles (single home; `queue.rs`)
- **One line in time.** What the engine is given is worked out one *moment* after another, each on its own sample: an input with all that is due by the sample it came on, then what falls due later, then the next input. So the end, the order, the cue each GO starts and every date are those of doing it all at once, whatever the clock does meanwhile.
- **A call does `CALL_WORK` of that and leaves the rest** (runtimes touched and actions told, some 20 ms in the binary; core has no clock). What is due waits in its runtime, what was asked for in `waiting`. `is_behind` says so and `next_wake` is then at once: the binary calls again with `Tick` as soon as it has read its messages. Only a `Tick` goes on with the work. Never add a loop over starts that does not ask `call_is_full`.
- **A moment is handed out when it is worked out** (`held`), dated on its own sample, and the call ends there so its answers come before the next moment. So all that one press or deadline starts, stops, fades or ducks falls together, late or not (`is_late`); the binary dates it as soon as it can and counts that into the lengths.
  - Bound: past `HELD_MOST` (16,000) actions what is no command (states, marks) is told ahead, and past as many commands they go out as they are. No mixer plays so many voices, so only a cycle about to be cut comes there.
  - What a moment is judged by at its end (ducks, playlist marks, GO protection: `end_moment`) runs once, not once a call. Anything new kept "of this call" must hold for a moment of several.
- **Falling behind.** Moments stay at most a quarter of a second behind the clock (`LAG_PART`): past it the deadlines before the next input are worked out as one, late, so a timed loop too dear for the computer does not hold a GO for ever.
- **What comes in while something waits** (`kind`; a new `Input` is put in one):
  - Starts, loads, moves and the ends of runs wait in line. Double-GO protection goes by when each was pressed; until its turn the playhead, what stands by and `go_protection` are as they were. A guest's stays a guest's (`set_guest`, `PlayheadMove::Guest`).
  - **A stop, pause, reset or panic has its turn in line like all else, one of everything too: the moment under way always runs to its end.** So all ends as if the work before the stop had been done at once, and nothing is cut, done over or made up for. Never cut a moment, nor act on its cues from outside its turn.
    - Each moment is handed out before the next is worked out, whatever stop waits: the binary sets what an Arm or Disarm cue changed first (`SetArmed`), and playheads move, before the next press is decided. Never keep a moment back for a stop, nor let one change anything but sound before its turn.
    - An edit does not wait: it is in the workspace at once, so starts that wait find the show as edited.
    - Stop All, Hard Stop All, Panic and Reset All also drop what waits and would only have made cues run, GOs with their playhead move too (`goes_with_a_stop_of_all`, exhaustive). What outlives the stop is carried out before it: playhead moves (not past Reset All), a waiting reset, a start that `lasts` (arming, a playhead, a target, a look, a message).
    - **That it is silent at once is the binary's** (skill `engine-control`, hush): it hushes what sounds as the stop comes and what is told until `stops_of_all` says it was handed out; `stops` counts all stops given and handed out; `asks` numbers all that was asked for and says which is the first not handed out. Messages (network, MIDI, timecode) of the moment still go out.
  - `tests/cue_engine/behind.rs` holds it: every order of two and three commands ends the same behind and not behind, and a stop of everything at every slice of a moment ends as the moment done and then the stop. A new input or cue kind goes into its commands.
  - The answer to a start that failed comes before what waits; news (lengths, media, devices) counts at once. An edit is something left to do (`model_dirty` in `is_left`), so a cue deleted meanwhile is stopped as soon as the moment under way is done.
- **Cycles.** Trigger cycles are possible (edits create them; commands do not check references). The work of the moment adds up (`chain_work`). From `CHAIN_WORK` on, some quarter of a second's, the start of a cue that has had `FEW_TURNS` (4) is dropped, told once for each cue by `ChainLimit` with the turns it had, and the queue goes on. So a big show with no cycle always runs whole, and a GO waits for a cycle no longer than that.
  - Not cut before twice that work: a cue whose stop, pause, reset, panic or stop-others would still change something (`would_silence`; not a disarmed or broken one, nor one that starts something itself).
  - An operator GO on a cue that is cut is `GoIgnored { reason: chain_limit }`: no start, no playhead move, double-GO interval not restarted.
  - The report that a sound has ended counts `EACH_END` more: a cycle can come back call after call by sounds that end where they start.
  - Cut, not deferred: a cycle never goes on at later ticks. One that moves time (a wait, a duration) is a timed loop, not a hang; Stop, Reset and Panic end it.
- A second act of a kind on one target in a call looks only at what has changed since (`act_again` in `repeats.rs`, by the log in `slots.rs`). A new act on many cues goes through it. Whatever an act goes by that is not in the cue's slot must be noted there too (`Slots::note`), and an act that finds nothing to do on a cue must not take it by `get_mut`, which counts as a change.
  - Where more cues have changed since than are in the group, it asks of those in the group alone (`Slots::has_changed`), so a cycle over many groups does not look at all of them for each. Of a cue whose run is no group's nothing is kept.
- A start, an end and a report cost what they touch, not the number of cues that run or are in the show (`start_budget` in `tests/perf.rs`).
  - On a path taken once per cue, a cue is found with `cue_in`, and its group, list, next cue or place with `find.rs` (the index), never `ws.find_cue`, `ancestors` or `tree::find_path`; never scan `self.slots` on one. Many triggers at one moment go in one input (`Input::Each`).
- A cue acting while its own action is under way ignores a trigger back to itself (`TriggerIgnored`).
- A test that needs all of what comes of an input calls again while `is_behind` (`handle_all` in `tests/common`), applying what Arm and Disarm cues did in between. The property `what_waits_for_its_turn_does_what_it_does_all_at_once` compares every action and date with an engine that has no bound, over a moving clock.

## Wall-clock triggers (single home)
- `WallClockWatch::advance(ws, WallTime { utc, local })` (`wall_clock.rs`) takes whole seconds of real (UTC) and local time (UTC plus the zone's offset) and returns the lists (`start_lists`) and the cues to start (workspace order, children included), the cues passed over (`missed`) and any step where local time did not move with real time (`jump`). The binary starts them with `Input::Start`, so rule 1 and the playhead rules of a hotkey apply.
- The first look only notes the time. Real time decides whether a step counts: 0 to `MAX_GAP_SECS` (2) real seconds; longer or back fires nothing and reports what local time passed (sleep, a held-up loop, the clock set by hand), with when each was due. `take_over` is the first look in a workspace another engine had open until a given second: whatever fell due since is missed, however short the gap (Q2009).
- Local time decides what fires in a counting step: only its last `real` local seconds (daylight saving starting or a zone change fires the first second after the skip and reports the skipped times missed); local time going back fires nothing. A cue never fires twice for one local instant (`fired`), so the hour daylight saving repeats fires once.
- A trigger whose time is out of range or with no day never fires; validation switches it off and commands refuse it.

## Reviewer checklist
- Does a new start path ask `is_cut`, count its turn and respect rule 1?
- Does a new path a cue in a cycle can take cost by what runs, not by the show? Does a start that waits die with Panic, Stop All and Reset All? Is a new input in the right place in `kind`?
- Does a new "ends" path respect rule 2 and the paused hold?
- Does a new path that matches on `Slot` treat `Slot::Lost` as owning nothing (no voice, no deadline, cleared by resume, stop and reset)?
- Is every new command for a voice dated no earlier than the run's last committed command?
- Does a new path that stops a voice say whether its effects ring (`StopHow`)?
- Does anything new read the clock or I/O in core, or iterate a hash map?
- Does a new input name a cue/run pair and ignore stale runs?
- Does a new input, query or action say whose it is, the show's or an audition's (`audition.rs`: `split`, `merge`)?
- Does an edit path signal `model_changed` / `model_changed_cues`?
- Tests use the virtual clock (`now` passed in) and a fixed seed.

## References (read when)
- `references/timing.md`: deadlines, lookahead, late starts, a list or cart started itself, per-voice monotonic commands, states, run ids, timer progress, timing equations, load-to-time, seek, scrub, the operation and event tables, second-trigger options, feedback matching. Read for any timing, state or trigger change.
- `references/groups-playhead.md`: group action, modes, playlist, halted playlist, random, child started on its own, group operations, GO, double-GO, playhead, stepping. Read for group, GO or playhead work.
- `references/crossfade.md`: a playlist that crossfades: rise, fall and join, which child leaves, next by hand, lengths, what is told. Read for playlist, `CrossVoice` or group-length code.
- `references/kinds.md`: control cues, cues aimed at a cue list or cart, GoTo, Target, Arm/Disarm, Devamp, Wait/Memo, Network cue semantics, `display_name`. Read when touching a cue kind's action.
- `references/fade-levels.md`: Fade cues and live level edits on playing cues, volume limits, edit takeover, live values, duck or boost others. Read for Fade, duck or level code.
- `references/effects.md`: tails (what effects sound after their cue), Stop against Hard Stop, Fades of effects, edits of a playing cue's effects. Read for any path that stops a voice, or that touches effects.
- `references/panic-transport.md`: Panic, Stop All, a cue's own panic, Reset All, Pause/Resume All, fade and stop others, played (second colour), previews. Read for any stop-everything, stop-others or preview change.
- `references/audition.md`: auditions beside the show: the second engine, outputs, what each side leaves alone, what the binary and the clients are told. Read for any change to auditions, or for a new input, action or query.
- `references/broken-and-edits.md`: static problems, availability inputs, incremental cache contract, model-edit following, running groups under edits. Read for broken-cue or edit work.
