---
name: engine-control
description: "Load when changing or reviewing the engine control thread, engine/crates/engine/src/control/: inbox, replies, model_changed, wake/tick, DocId, voices, Action to mixer commands, patch slots, priming, feedback, mixer faults, lost-event reconciliation, budgets, pre-show check, hotkeys, wall clock."
---

# Engine control loop

`Control` is the engine's single control thread: it owns every open workspace, its undo history, its cue engine and the output devices' mixer controllers, and turns cue-engine `Action`s into mixer, disk-stream and network commands, and mixer/stream/probe events back into cue-engine `Input`s.
  Semantics of the actions live in skill `cue-engine`; audio-thread behaviour in `audio-mixer`; devices and loss policy in `devices`; media probes and the stalled-volume gate in `media-files`; open/save/close and writers in `persistence`; startup/shutdown in `engine-lifecycle`; OSC and Network cue sending in `osc`.

## Must not break
- **The control thread never touches the disk, sockets or the device layer.** Reads and saves go to the document worker and writer, probes and preloads to probe workers, sends to per-destination workers, device open/close/list to device threads. A GO never waits on any of them.
- **No thread or clock of its own.** Time is the master clock: the primary device's sample counter (skill `devices`, several devices). Wall clock is used only by the device policy, the master clock while the primary is away and another device plays, the probe/document watchdogs, autosave pacing and wall-clock triggers.
  The watchdogs and autosave pacing measure on monotonic clocks (`probe_clock`, `stall_clock`, `autosave_clock`, injectable), never on the epoch clock `ControlConfig::clock`, which can step (NTP, a date change).
  The epoch clock dates things (backup names, log times, wall-clock triggers) and paces only log and push throttles, which count a clock gone back as time passed (a step forward lets one report through early).
- **Every workspace edit reaches the cue engine** (only through `DocModel::edit()`; a forgotten signal must not compile). A refused or no-op command changes and broadcasts nothing.
- Exactly one `result` per command/transport/undo/redo/request, and `model_changed` goes out before it.
- `VoiceId`s are engine-wide and never reused; each has an owning doc. A voice event no open doc owns is dropped.
- A patch slot is never handed out while a voice may play through it, and no edit re-routes or silences a voice that is sounding (except a playing cue's own patch change, which follows by crossfade, and its patch moving to another device, which moves it there in step by a crossfade between two voices).
- A start that will never play fails (`StartFailed`: cue skipped, auto-follow fires) rather than showing as running with no sound.
- No feedback is handed to the cue engine before the sample it reports (`now > at`).
- A lost mixer event must never leave a cue running for ever (reconciliation).
- Every volume limit holds for every level the model keeps and every playing fade.
- Debug and release behave alike. Test-only fault switches never compile into a shipped build.

## Shape
- Two drivers call the same `Control::handle(message)` and `Control::tick()`: `runner::run` (control thread on a device; the engine starts with no doc open; `--open FILE` goes through the same `open` request a client sends) and `offline::OfflineShow` (renders one block, then ticks; no sleeps or wall clock).
- `Control` is one `Engine` (`Outputs`: per device a mixer controller and `Backend`, and the master clock; disk streamer, `VoiceIds`, `Patches`, probe pool, media watch, workers, outbound channel) plus its `Doc`s in open order, at most `MAX_DOCS`. A `Doc` is workspace, `History`, `CueEngine`, `Voices`, `MediaCatalog`, `PlanChecks`, `NetOut`, file state. `Backend` (`Device` or `Offline`) is what only a device has; the offline driver has one output.
- **Every mixer command goes through `Engine::send_commands`** (voice commands, routed by voice to its device's mixer and dated there) **or `Engine::send_on`** (patch-slot commands, each for the output it names). Every mixer's events are dated back in master time before they reach a doc.
- **`DocId` is handed out in open order and never reused**, so a late answer or event of a closed doc cannot be taken for another's. Worker answers are tagged with the doc (and a document-worker answer names its request) and dropped for a doc closed since.
- **One wake (`Control::tick`)** runs the engine-wide steps once, with zero docs too, then each doc, then the closing steps:
  1. master clock follows the devices; each device (a loss or return acts on every doc); devices a mapping names opened; every mixer's events routed to the owning doc; catalog key changes and media watch batches; one meter read (every mixer) when due;
  2. each doc's tick (events, streams, deadlines, priming, progress, warnings, saves);
  3. probe and document-worker watchdogs; freed slots handed to docs waiting; autosave removals; settings, health, status; every mixer's `pump()`.
- Client messages arrive as `Inbox::Conn { doc, .. }` (a WebSocket or OSC connection bound to a doc, or the app connection `None`).
  `Control::app_scope` takes the app-scope messages first: `new open open_recovery scan_recovery discard_recovery list_devices set_output_device set_buffer_size log_tail set_output_overrides close panic hotkey`. Everything else goes to the sender's doc (`no_workspace` for an app connection or a closed doc). `Inbox::Client` (tests, offline driver) addresses the first doc.
- Every broadcast is an `Outgoing { doc, message }`: a doc's reports tagged with it; the engine's own (`log`, `log_entry`, `status`, `workspaces`) with `None`.

### Threads
| Thread | Owns | Notes |
|---|---|---|
| control `openlab-control` | `Control` | crossbeam inbox in; bounded tokio outbound channel out; SPSC to the audio thread |
| probe workers (2, all docs share) | `probe`, `preload_within` | two job queues, high priority first; answers via `Inbox::Probe(doc, _)` |
| waveform reader | `build_waveform` | one read at a time, bounded queue. **Never a probe worker**: a GO waits on probes. A read past its timeout is abandoned and fails `io` (not counted as a stuck probe worker); after `MAX_ABANDONED_READS` waveforms answer `io` until restart |
| document worker | show reads, recovery scans, `settings.json` writes | answers via `Inbox::Doc` |
| writer `SaveWriter` | serialising/writing saves and autosaves | polled each tick |
| device, device list | the cpal layer and its stream | via `Inbox::Device`; control never calls the device layer |
| input `openlab-input` | the audio input streams (Mic cues) and the input list | via `Inbox::Input`; one job at a time, timed out as a device job is (skill `devices`, "Audio inputs") |
| disk workers (2), openers (4) | decoders, resamplers, rings; openers only open files | `prepare` does no I/O; a hung open stalls only its stream |

While a waveform read runs the reader sends `Inbox::WaveformPartial`; `Waveforms::partial` turns each into a `waveform_partial` for every request waiting on that ticket, only when it holds more columns than that request last had, and drops it for a ticket no longer waited on (reset, given up, answered).

## Inbox and replies
- `Inbox::Client { message, reply }` is already decoded and authenticated. `reply` is an unbounded tokio channel, outbound is bounded with `try_send`: the control thread only ever sends without blocking.
- Transport actions map to cue-engine inputs and are handled at once; `result` ok means "handed to the cue engine". `hard_stop` = `Stop` with no fade; `stop_all`/`hard_stop_all` = `StopAll`.
- **Command / undo / redo** order: `History` through the write guard (tells the cue engine `model_changed_cues(footprint)`, or `model_changed()` when `Footprint::is_model_wide`: settings, patches, lists), `MediaCatalog::sync_cues(footprint)`, one `model_changed` broadcast, a `document` broadcast, the `result` with that revision, then one `Tick` so the edit takes effect now. The network layer keeps `model_changed` N before a `result` with `ok.revision = N`.
- An undo/redo step that removes an active cue is performed and the engine stops the cue as for a delete.
- `unsignalled_model_changes()` is checked after every engine call; a rise is logged at `error`.
- **`RollbackFailed`** (a wrong inverse left the workspace partly changed; core cleared history) is an edit nobody can undo: error log, `revision += 1`, full `model_changed()` signal (anything may have changed), catalog `sync` (probe results kept), `document` plus a whole `snapshot` to every client, then the `command_refused` reply (`DocCx::partly_changed`).
- Requests: `snapshot` answers `snapshot` then `result`; `list_devices` answers from the last list read (no device call); `relink` and document requests see `persistence`/`media-files`.
- `Inbox::Shutdown` or `goodbye { shutdown: true }` ends the loop, which hard-stops the show (two Panics).
- `Inbox::Trigger { source, detail }` precedes each client/OSC transport action; the loop logs at most 5 per source per 10 s and summarises the rest.
- `Inbox::Midi(MidiNews)` is the MIDI thread's: device lists, failed sends, and one `Input` wake while received packets wait in their own bounded queue (512). A turn (that wake, then each tick while any wait) acts on at most 64 received messages, so a flood never holds back the tick. `Action::SendMidi` goes to it with `try_send`. Skill `midi`.

## Model changes
- A doc's workspace and cue engine live in `DocModel` (`control/model.rs`) with private fields. The workspace is written only through `DocModel::edit()`, a guard whose drop calls `engine.model_changed()`; `touched(footprint)` / `ended(footprint, result)` end it with `model_changed_cues(footprint)` instead.
  Every path (command, undo, redo, relink, save-as re-spelling, `SetArmed`, a copy's fresh id) goes through it. A footprint that misses a cue is not caught by types; debug builds' edit cross-check counts it (skill `cue-engine`).
- An edit that changes nothing (`Ok(false)`, empty footprint) costs no rebuild, revision, `model_changed`, `document`, or dirty flag.
- Exactly one `model_changed { revision, upserts, deletes }` per model edit; revision rises by one per message, so a gap means the client asks for a `snapshot`. A newly opened doc is a `snapshot`, not a diff.
- Contents come from `Command::footprint()` (a transaction is the union; undo/redo use the step about to be applied, `peek_undo`/`peek_redo`), read back with `model_changes`, never by diffing workspaces.
- **`deletes` are applied before `upserts`**: every removed or moved cue is a delete, every named cue that exists after is an upsert at its final `(list, parent, index)`, in tree order. A named cue inside another named group is not sent twice (the group upsert carries its subtree). So several moves in one transaction land correctly.
- Settings, cue list, patch and network patch edits add those upserts/deletes first (a reordered collection sends every item at its final index), tell the engine with `model_changed()` (patches decide which cues are broken; lists own playheads) and call `sync_patches`.
- Coalescing: `History::execute_coalescing`; a key over 128 bytes is `bad_request`.
- `Workspace::apply_changes` is the reference client; property tests assert mirror == engine workspace after random command/undo/redo sequences.

## Time and wake
- `block` = frames per device callback, the largest of the devices that play (offline: step size). **`now = master clock + block`** is the earliest sample a command can still hit. `EngineConfig::lookahead = block`, so a call commits deadlines in `now .. now + block` and no voice start is scheduled beyond it.
- `tick` runs `Input::Tick` only when `engine.is_due(now)`. `runner::run` waits until a message, the next deadline enters the window, a deferred report is due, or `MAX_WAIT`, then ticks. A message ends any wait at once, so GO is never delayed. Wake jitter never shifts audio: every transition is computed from sample time.
- **No spin on a stalled clock.** A device can stall without an error; a deadline just outside the window would then give a tiny hint over and over (a full tick per wake). When the last tick saw the master clock unchanged, the hint is at least `MIN_STALL_WAIT` (or a quarter block if shorter). The first wake after progress is not floored; while no device plays the hint is `MAX_WAIT`.
- Tests pass a fixed `EngineConfig::seed`; the engine seeds from `entropy_seed()` so random groups differ per run. Each doc's seed is the configured seed plus its `DocId`.

## Voices and actions
Every run segment gets its own `VoiceId` from the engine-wide `VoiceIds`; `RunId <-> VoiceId` kept both ways; an id is forgotten once its doc's table no longer knows it (checked after each meter read) or the doc closes.

| Action | Carried out |
|---|---|
| `LoadVoice` | slice table, `prepare` (or wait for the probe); kept as the run's stream |
| `LoadVoiceAt { position }` | as `LoadVoice`, the table planned from a file frame (`plan::cue_slices_from`); a `StartVoice` offset 0 uses it. Starts with the cue's fade-in only at the in point |
| `SeekVoice { run, from, at, position }` | see "Seek" below |
| `UnloadVoice` | stream dropped |
| `StartVoice { run, at, offset }` | loaded stream, else the cue's primed one (offset 0 only), else a fresh `prepare`; `VoiceStart` with the model's levels; then `ActionLength` (below) |
| `StopVoice { at, fade }` | mixer `StopVoice` with the curve; record goes with `VoiceFinished` |
| `RelocateVoice` | the voice moves to its patch's current device: a new voice there from where the sound is, crossfading `MOVE_LEAD` later (reference `patch-slots`) |
| `PauseVoice` | native mixer pause (position and ring kept) |
| `ResumeVoice { run, paused, at }` | mixer resume re-keys the voice to a fresh id for the fresh run |
| `Ramp` | mixer `Ramp`, or one `RampSet` for a run of ramps of one voice with the same date and fade; no gangs (Fade and level-edit values are already per output). Fade cues and level edits on a playing cue are carried out alike |
| `DuckVoice` | mixer `Ramp { target: DuckCap }` (its `cap`) then `Ramp { target: Duck }`, both over its frames (0: the de-zipper, or at once on the start sample); the duck stage moves evenly in dB |
| `DevampVoice { stop }` | mixer `Devamp`. A pending devamp is re-sent for the fresh run after a resume; a native pause keeps the first and answers `DevampScheduled` tagged with the fresh run, not `DevampIgnored` |
| `PreviewStart` / `PreviewStop` | as start (offset 0, never a primed stream) / stop, on the cue's own patch (no audition output exists) |
| `SetArmed` | applied to the model through its guard (engine told) before the engine's next call, then `model_changed` with each changed cue; not an undo step; honoured for the rest of that call |
| `SendOsc` | to the destination's worker (never control-thread I/O, never audio thread); a failure is a warning, not feedback; names are looked up off-thread; the destination is never probed. See skill `osc` |

- **Routing at `VoiceStart`**: as many cue outputs as the patch has (1 to 128; a later move to a bigger patch widens the voice with the ramps for the outputs it adds); master; cue output at its level (muted: silent); listed crosspoints; the patch's matrix; integrated fade-in (none when starting part way in) and fade-out; dB to gain with core's `db_to_gain`. Levels are read once at start; an edit while playing reaches the voice only as engine `Ramp`s, never a restart.
  - An Audio cue's own fade shape goes with the fades, and with its lock off the fades are placed by the file's own start and end (`fade_envelope`). Read at the start: a shape edit is heard from the cue's next start (QLab 5 manual p. 180).
  - The run's fades as its first voice started them (`Fades`: lengths, curves, shape, offsets) are kept on its record (`VoiceRec::fades`) and handed to a seek's or a move's record: the voice taking over plays them, the fade-in `shown` frames on (`in_before` + its elapsed time), under its own `VoiceStart::crossfade`; a run started part way in has no fade-in, nor do its moves.
  - **A voice taking over plays the fades of its file frames** (a seek, a move to another device or to its cue's edited plan, a Video cue's hand-over, the resume of one made while paused): the mixer's fades follow the file frame (skill `audio-mixer`).
    - So `voice_start` only sets `in_before` to its table's first file frame less `Fades::in_from` (the file frame the run's fade-in begins on: the start time, or the file's start with the lock off). Both voices play the same file frames at the same level across the crossfade, so no take-over steps the level and none waits for the mixer.
- **`ActionLength`** after a start of a finite action: `offset + table frames (+ delay if held)`, so the engine owns the end as a deadline on the exact sample (auto-follow and playlists do not wait for the mixer report).
  After `DevampScheduled` send the new length (leave sample plus the rest of the table; the leave sample alone for a devamp stop); none while what follows loops for ever. Previews send none. An offset at or past the table's end is an empty plan: nothing plays and `ActionLength { frames: offset (+ delay) }` ends the action on its start sample.
- **Pause by stop and restart** (a binary without native pause) must restart with the Fade levels and ramps from `fade_ramps(cue, at)` on the resume sample (start with each `value`, then `Ramp` for each still moving), and must never report its stop as `ActionEnded`. This engine pauses natively.
- **Seek** (`voices/actions.rs`): `SeekVoice` makes a record for the fresh run at the file frame (`moved`) and retires `from`'s (its events are no one's, it shows no progress). A playing `from` plays on until the moved stream is primed (checked each tick, at most `SEEK_PRIME_WAIT` 0.25 s), then one batch stops it with a `SEEK_CROSSFADE` (10 ms linear) fade and starts the moved voice with the same `crossfade` on the same sample; `ActionLength` counts from the move (+ the wait as `delay`).
  - A Video cue's sound takes the rest of its picture's plan from the point instead of a file frame (`SeekTo::Plan`, skill `video`).
  - An Audio cue's moved record reads the file `from` plays (`VoiceRec::source`, handed to `prepare` as `own`), as a move to another device does: a cue relinked since its start jumps within its old file, and its next start plays the new one (skill `qlab-behaviour` Q902).
  - Relinked, it is planned with the plan `from` plays (`keeps_plan`: `prepare` takes that `Planned` for the cue's trims and slices, which are the new file's). A Video cue's sound still reads its cue's file.
  - That file lost (its stream fails): as a move (`Voices::lost_file`, reference `patch-slots`), a cue's new file of the same layout is read instead. Otherwise a playing `from` plays on where it was (`give_up_move`, never retried, one `seek_refused` notice per voice, however many seeks are refused); a paused one fails its run.
  - A `from` that plays on so takes the seek's run, which the core counts from the seek's start: its `delay` (the core's count less its own, so below 0 here) is set to that, and it tells the run's length in that count, so its end and auto-follow keep their sample.
  - A paused `from` is cut at once and the moved record waits paused (stream prepared now) for the resume. A stop or pause before the swap lets `from` go (with the stop's fade, or the crossfade).
  - Levels during the wait: commands for the fresh run queue for the moved voice, and every gain command also goes to `from`, which is what sounds. On the swap the queue is caught up (`caught_up`): each gain set where it stands then, followed by the rest of a moving ramp, so a Fade (and its stop of the target) ends on the sample the engine planned. A resume or a held start replays its queue from the start instead, as a paused voice does.
  - Bursts: a seek of a record still waiting replaces it (and inherits the voice it was to replace); each cue prepares at most one seek or load-at stream per `SEEK_PREPARE_INTERVAL` (50 ms, `seek_gate`), the rest wait for the tick; a swap waits for the cue's last crossfade to end. So a burst costs one stream and at most two sounding voices per cue. A started cue (GO) never waits on the gate.
  - Progress: elapsed is `shown` + played (`shown`: the point's place in the action from the top, a forever loop counted once); a waiting move already reports its point.
- **Slice table** (`plan::cue_slices`): trims, markers and play counts, then skip `offset` frames with loops unrolled. A table that cannot be built fails the run if started anyway (`StartFailed { stream_failed }`, or `ActionFailed` if only loaded, plus `bad_plan`). As soon as the file is probed the plan checks make the cue broken (`slices_unplayable`, or `nothing_plays` when every slice inside the trims is skipped) before any GO.
- **Playback rate** (AUD-13): a cue's rate and pitch switch are read when its run starts (`speed_of`); the table, offsets, lengths told and seeks are then in played frames (skill `audio-streaming`). A Video cue's picture and sound get the same rate: the plan's passes carry `speed`, its sound's table is played frames.
- **Rate fades** (`voices/rate.rs`): a `Ramp` of `LevelParam::Rate` (an Audio cue's own Fade) is taken by `Voices::fade_rate`, not the mixer.
  - It sets the record's `wish` (the rate on the master clock), and `follow_rates` (each tick, from `execute.rs`) swaps the voice for a gliding one (`prepare_gliding`: the table in file frames at rate 1, a `RateLine` from the swap on) on one sample, a lead (`MOVE_LEAD` plus a window) after the ramp's start so the speed never steps; once the ramp is over it is swapped back for a plain voice at the rate it ended on.
  - Its record keeps the `line` and the table frames it leaves on (`leaves`); `heard`, `played_by`, `speed_at` and `clock` map between clock and table through the line.
  - Devamps, end edits, pause, seeks and device moves of a gliding voice are worked out on these (`devamp_gliding`, `EndAt` entry 0 plus `redo`), and the swap is tried again when its stream is late (`rate_given_up` after the move limit). A Video cue's sound takes no Rate ramp (`sound_action`).
- The table is made when the voice is prepared and never changes under it but for its end (`EndAt`) and devamp cuts: the disk stream has written its loops ahead into the ring. The start time edited while the cue plays is heard from its next start.
- **Slice markers and play counts edited while it plays** (`voices/replan.rs`, after every edit of the cue, after its end time is followed; skill `qlab-behaviour` Q886, Q886b): an Audio cue's show voice whose `Planned` slices or counts differ from the cue's, where the new plan plays (`cue_slices` from the top, the planned start time kept), feeds `Input::PlanEdited`.
  - Only if `replan_plan` can take over from where the sound will be, so a voice left on its plan is not moved on every later edit. The core relocates the run as for a device move (`RelocateVoice`, a fresh run, its length forgotten, paused too).
  - `relocate` and `replan_move` plan the move with `replan::plan_move`: the cue's new plan from where the old voice's sound is on the swap (`here`: file frame, slice, passes done and left, a devamp cut ahead), else `move_plan`. The swap is `MOVE_LEAD` after the edit, on the same device, both voices crossfading over the same frames (`SEEK_CROSSFADE`); a late stream moves it on by a lead, then gives up (`move_delayed`, the slices message) and is retried (`take_due_moves` follows plans too).
  - The move's length is told by its start (`try_start`), not by `relocate`: a give-up tells the old voice's again (`length_from`).
  - A stream that cannot be made (the open-stream limit), or that cannot open the voice's file, gives any move to another device up too (`Voices::replaces_playing`, `lost_file`), never breaks the cue while its old voice plays. The `move_delayed` text names the cause (`GiveUp::Late`: not read in time; `GiveUp::NoStream`: could not be streamed; `GiveUp::Lost`: the file can no longer be opened).
  - Whenever a waiting move takes an edited plan after a length was told for the run (`take_move_plan` with `planned`, or `relocate` replanning: a device move waiting to swap, a paused device move of a voice whose edit waits to be retried), it feeds `Input::ActionLengthUnknown`, so the core does not end the run at the old plan's end while the new voice plays on.
  - A pause inside the lead plans the move from the pause with `plan_move`; a devamp answered inside it (`moved_devamp_answer`) with `replan_to` and the move's own edited plan, and tells no old-plan length then.
  - `replan`: the rest of the pass under way, then the slice's passes of the new count with the pass under way counted (passes its table started past counted from the old plan's count), a slice cut anew in its first pass, then the new plan's later slices. A devamp cut ahead still leaves; a point in a skipped slice goes on from the next slice that plays; none left past the point, or over `MAX_SLICES`: the voice keeps its plan.
  - A Video cue's voice never follows by itself (`edited_plan` takes Audio cues only): its picture follows the edit and hands the voice the plan (skill `video`, Time and loops; `replan::replanned` is the same `here` and `replan` on the picture's table).
    - That seek is a hand-over (`hands_over`): it swaps on its own sample in the commit window or tells its picture `HandOver::Late`, never starts late; given up at `swap_limit` or on `NoStream`/`Lost` like a device move (`HandOver::Dropped`, the old voice keeps the run, `move_delayed`, retried), and taken back untold by its picture (`withdraw_hand_over`, `GiveUp::Withdrawn`). It carries the run's fades on as any seek does (`VoiceRec::fades`), the fade-in on from where the run's time is.
    - Swapped in, it tells its picture `HandOver::Swapped` with the swap's sample; the picture takes the new plan from there and its fades stay where they lie in the file (skill `video`).
  - A marker put just where the sound is ends a pass there: the table starts with that slice's next pass and the voices swap with no crossfade (`hard_swap`), as the seam is the plan's own. A pass of the old plan ending within the crossfade after the swap moves the swap onto that end (`clear_of_seams`), so the old voice never jumps while it fades out.
  - A move already waiting to swap is planned again. A move with no old voice to take over from (paused, or resumed and waiting for its stream) plans its own table again from its start, the slice under way counted as the plan it follows had it (`replan_rest`). A start not in the mixer yet with a stream (a seek waiting for it to fill, a cue loaded) gets one prepared from the new plan, or keeps its own if none can be made (`prepare_again`).
  - An edit after which nothing plays keeps the sounding plan (the cue shows broken once stopped). A move's record always keeps the plan its table was made from (`MovePlan::planned`; `edited` when it is the cue's edited plan), so an undone edit leaves the old plan for a later end-time edit.
  - Previews keep their plan until started again, and so does a voice whose cue was pointed at another file since it started: it plays its own file to its end (a move to another device reads that file too, reference `patch-slots`).
- **End time edited while it plays** (`voices/end_time.rs`, after every edit of the cue: drag, typed value, OSC, undo; skill `qlab-behaviour` Q651-Q653). Each record keeps what its table was planned from (`Planned`: the time and loops then and the probe; carried by a seek, a Video cue's seek and a move to another device).
  - With the new end and the rest as planned, `new_end` finds how the table ends: the entry of the new last slice becomes the last at its new length (`frames` 0: the table is past it).
  - A playing voice gets `EndAt` dated now (not before its start or latest resume) and its stream `set_end`; its `table` and `total` follow, and the core is told `ActionLength` = where it is now plus what is left (so behind the playhead: the action ends now, its continue there). A paused one keeps it for its resume.
  - Only while the cue engine still runs the action (`CueEngine::runs_action`; a voice a seek or move is taking over counts as the run taking it over): an action already ended on its known length, dated up to a lookahead ahead, plays out its old end and is never lengthened under a cue shown idle. The same holds for a picture.
  - The edit feeds `Tick` at `now` before it follows the end: a message is handled before its block's tick, so without it an old end inside the window the tick commits would still look ahead, the voice would be moved, and the core would then end the action on the old end anyway (sound playing on past it, or stopped short of the follow). A Video cue's end action also takes its picture and sound (`end_pictures`, `end_sounds`), so they end with the action whichever end the voice was given.
  - A record not started (loaded, a seek or move waiting) has its prepared stream and handed-on table cut the same way; nothing left drops the stream, so its start ends at once. A move waiting to swap tells the core its new length.
  - Not followed, kept until the next start: the new end's slice loops, the end moved past a marker the table lacks, or a grow after a cut dropped entries the stream may have written (`Planned::grows`).
- A skipped slice (`PlayCount::Skip`) has no entry in the table: `offset`, the lengths told to clients and a seek all count only what plays, and `cue_slices_from` a point inside a skipped slice starts at the next slice that plays (none after it: the end of the last one that does).
- **Waiting for a probe** (a Video cue's picture waits the same way: skill `video`): a start/load whose file is not probed waits (`probe_wait` notice); commands for it are queued and replayed after the start, a pause holds it, a stop drops it. On the answer it starts at `max(start, now)` with `cold_start` (delay counted into `ActionLength`); a failed probe fails the run.
  **A start held past `PROBE_HOLD_LIMIT` (sample time) fails with `StartFailed { stream_failed }`** and `probe_timeout`: cue skipped (auto-follow fires), broken until reset or started again; a late answer clears the file's static problem but does not restart it.
- **A stream that never opens** (volume hangs after the probe): the voice starts cold, plays silence, and holds one opener, never a disk worker.
  Still not primed `STREAM_START_LIMIT` after its start (paused time excluded): stopped at once with `stream_timeout`, and its run fails when the mixer reports the end (`StartFailed` if nothing was written), so it never plays late if the volume answers. A shorter cue has already completed on its planned end; its silent voice gets the same stop.
- Probe order, stuck-worker replacement and the stalled-volume gate: skill `media-files`. A re-probe keeps the last answer (primes, preloads) until the new one arrives.

- **Mic cues** (`control/inputs.rs`, skill `devices` "Audio inputs"). Priming a Mic voice (`priming.rs`) taps the open input its patch reads (`InputTable::get`) instead of opening a file: a live source is never reopened (`Source::open` is `None`), so a seek, loop or device move cannot replay it. A live voice's end of stream is a lost input (`device_lost`), and its underruns are no `underrun` notice: they are drift gaps, counted by the input.
- Editing what a playing Mic cue reads moves it (`DocCx::follow_inputs`, called from `follow_devices`); its loss stops it through `fail_as_lost`, as an output device's loss does.

## Patches and levels
- Each patch uses the mixer slot allocated to its id (reference `patch-slots`), on its device's mixer. Each is resolved with `resolve_patch` against machine settings and the **playable** devices (the open devices that play, each with its output) and sent as `Availability` on open and on every change (edits, device list, loss, reopen, a device opening). A patch mapped to a device that is absent, away or not open yet resolves `device_missing`.
- A mapped patch routes cue output `o` to its device channel at patch master x output level (muted 0; polarity: negative gain); all else 0. Only changed entries are sent. A workspace has no global master: `SetMaster` is never sent (unity). Level changes ramp with the de-zipper.
- **Volume limits** (`settings.output_max_db`/`output_min_db`): every level the model holds is within them; a command clamps what it sets; a limit change puts every level above it at the limit **in the same undo step** (`Command::prepare`, one transaction). The cue engine pulls a Fade's or moving level within a narrowed limit in the same call, so nothing plays louder than the maximum 10 ms after it is lowered.
- Default mapping and the set-mapping request: reference `patch-slots`.
- Live fade preview: `set_live_fade_preview` sets `CueEngine::set_live_fade_preview` on the doc's engine (skill `cue-engine`, reference `fade-levels.md`); `DocumentState::live_fade_preview` reads it back. Runtime only: not in the show file, no undo step, off at open. The previews are ordinary `Ramp` actions, carried out as any level edit.
- Mixer outputs have no per-device-output setting and no per-output delay; a patch output's level, mute and polarity are its matrix gains.
- A cue's `meters` entry has one peak per output of its patch (`Engine::cue_outputs` is only the read stride); a patch's output meters come from its device's mixer, one per mapped channel.

## Priming and preload
- After every playhead change, model change, probe answer, landed preload and freed show voice, the loop keeps primed (stream prepared and filling): the next `PRIME_CUES` from each playhead, their targets (a group primes its audio cues), and every cue whose hotkey trigger is on (`Triggers::active_hotkey`); only armed Audio cues with media and no run, at most `MAX_PRIMES`.
- A target there is what the cue acts on now (`CueEngine::acts_on`: a Target cue's temporary target, else its own); a change of temporary targets (`temp_target_changes`: a Target cue ran, a reset or Reset All dropped one) dirties the primes, so GO never finds the old target primed and the new one cold.
  - Video cues with a file and a patch for their sound are primed too (the stream of the audio track they play); one whose file is known to have no sound is left out of the set.
  - The same pass opens the pictures of the first Video cues near the playheads on the stage host (`prime_pictures`, a set of its own: any Video cue with a file and a stage; skill `video`).
- A voice start can be held with a Video cue sequence (`Voices::apply_gated`): it stays waiting (stops, pauses, resumes and level changes act on it as on any waiting start) until `open_gate` lets it start at its sequence date plus the hold, counted into `ActionLength` (skill `video`). A playing voice's mixer stop made in that call is held too and dated by the same hold (`send_stops`): the cue engine ends the stopped run on its own date and ignores the later finished report.
- A prime is used by a start from the top only if file, probe, trims/slices and source (file or preloaded samples) still match; otherwise it is released. A start without a prime is cold: audible once its ring fills, `cold_start` notice, **never a failure**.
- Primes are one pool across docs, at most half the streamer's `max_streams` (primes must never take a permit a start needs; a start finding none fails `stream_failed`). Each doc keeps what it wants while all wants fit; otherwise max-min fair shares: a doc over its share lets go of its least urgent primes next pass, a doc under it fills at most 4 rings per pass (no disk burst).
- **Preload** (a cue asks, or the probe advises `preload_advised`): decoded on a probe worker within `preload_budget`, one budget for all docs, given back when no cue uses the file or a doc closes. Over budget or failed: it streams, listed `preload_over_budget` / `preload_failed` (as `damaged_media`: at most `MAX_NOTICES_OF_A_KIND`, 50, files a kind, then one notice counting the rest).
  The catalog counts per file the cues using it and asking for preload (from each edit's footprint); only a change of mind acts, so an over-budget file is not retried when budget frees elsewhere. A voice playing from samples keeps them; a preload answering after release is ignored.

## Several docs
- Panic and hotkey are **app-scope** and fan out to every doc; Pause All, Stop All, GO and the rest act on the doc they are sent to.
- **Panic** (`panic_all`, Esc or `transport: panic` on an app connection) panics every doc as a `panic` transport (twice within the fade is a hard stop in each).
- **Hotkeys**: `Control::hotkey` (`phase: down`) sends `Start` for every cue of every doc that `Workspace::cues_with_hotkey` returns (same key and modifiers, workspace order; shared hotkeys all start, no warning). A doc whose workspace map (transport, selected-cue or cue-editing keys) uses that key starts nothing (the workspace action wins; that action is the front window's, not the engine's; the engine does nothing on a cue-editing key).
  `Control::hotkey_released` (`phase: up`) sends `TriggerReleased` to the same cues; a cue whose second trigger is not on release ignores it. A press on a paused cue resumes it. Semantics: skill `cue-engine`.
- **Wall-clock triggers** (`control/wall_clock.rs`, TRG-05): each wake reads `ControlConfig::clock` once (`Engine::read_local_time`) and adds `ControlConfig::local_zone`'s offset (`LocalZone::system()` set by the host: a thread `openlab-localtime` works out the next 4 s of offsets every 250 ms, as the zone database may be read from disk; the control thread only `try_lock`s it and keeps the last offset; default and stepped virtual device: UTC). 
  Each doc's `WallClockWatch` (core) is new with the doc, so a time already passed does not fire. It gets the wake's UTC and local seconds.
  The cues it returns get a `start` transport, as a hotkey's do, with a `trigger` log record (source `wall clock`; `warn` for a disarmed or broken cue). A missed cue is a `warn` record and a `wall_clock_missed` notice (`runtime` warning with the cue, at most 20 a step); a jump is logged only when the doc has a trigger on.
  No local time (zone thread not started: host uses `LocalZone::unknown()`, never UTC; first lookup not answered): nothing fires, the watch starts afresh when time is known, and a doc with a trigger on gets one `error` record and a `wall_clock_unknown` notice after 2 s. Tests set a `ManualClock` and `LocalZone::fixed`/`new`/`unknown`. Rules: skill `cue-engine`.
- **Open** is refused (`command_refused`) while another document request runs (one at a time, engine-wide) or with `MAX_DOCS` open, and with `io` while reads are stuck.
  The document worker builds the doc's parts (`DocParts`: workspace, followed cue engine, catalog index with paths resolved, slice-plan checks), so installing on the control thread is an insert plus probe jobs, slot commands (`SnapPatch`), first reports, `result { opened { doc } }` and the `workspaces` list. Install and close stay under half an audio block.
- **Close** order: `no_workspace` if not open; `unsaved_changes` unless `discard_changes` (then the autosave it wrote is removed after any write in flight).
  Cues stop as a double Panic stops them; orphans and every voice it has in the mixer are hard stopped; then its slots are zeroed and freed on the same sample (`Patches::release_doc`); voice-id owners, logged states, warnings, watched files and waiting probe jobs dropped; the doc is dropped on the document worker (preloads can be hundreds of MB). Other docs are untouched.
- **Device loss** stops every doc's cues on that device (policy: skill `devices`); logged once with the total, each doc's clients get `device_lost` with their own count. A device opening or reopening with another block size changes the largest block: the new lookahead goes into every doc's cue engine before the engine's block changes; if one cannot, all keep the old one and a warning says commands may land late.
- Shared and counted once: probe pool, preload budget, prime pool, media watch, look-up bound, network override, meter read, health, status.
- **Zero docs**: every engine-wide step still runs; workspace messages answer `no_workspace`; app-scope messages (including `new`/`open`) are still carried out; shutdown still shuts down. The engine starts with none (`Control::empty`); `Control::new(ws, ..)` is `empty` plus doc 0.

## Outbound
- Policy and message inventory: reference `outbound`. The channel is bounded (`OUTBOUND_CAPACITY`). Meters and progress drop first at half full; sequenced messages (`runtime`, `model_changed`) and logs that do not fit are dropped and clients recover by `seq`/`revision` gap with a snapshot; `document` and `warnings` that do not fit are re-sent, newest, once there is room.

## Offline driver
`OfflineShow::step()` hands the inbox to control, **settles** the streams, renders one block, then ticks.
  Settling waits (blocking, outside `tick`, with a 30 s timeout counted in `stalls()`) until every playing stream has written what the block will read and every prepared stream is primed; that makes renders exact and repeatable (a device never lets disk workers fall far behind; a faster-than-real-time render would).
  It also waits until no Video cue's start waits for its picture's open (`wait_for_pictures(false)` turns that off for a test of a slow or hung open).
  What a voice will read is counted in voice frames (`StreamHandle::wait_fed`), not frames written: after a devamp cut the ring also holds the stale loop frames the voice skips, so the written count runs ahead of the voice and waiting on it lets the voice run dry. `settle_media()` waits for probes and started preloads; `render_only(frames)` renders with no tick (a late control thread).
  Every wait for another thread (`settle_*`, `wait_for`, `send_until`) gives up after `SETTLE_TIMEOUT` (30 s), counted in `stalls()`; test support `set_settle_timeout` changes it for tests whose workers lean on a slow platform framework (the video tests).
  A wait of `SLOW_WAIT` (10 s) or longer is reported as it ends, straight to stderr past the test capture (what was waited for, the test thread, the calling line via `#[track_caller]`) and kept in `slow_waits()`, so a run that is only slow (no test fails) still names where its time went; test support `set_slow_wait` changes the threshold.

## Performance budgets
Numbers are asserted in `engine/crates/engine/tests/perf.rs` (a 2,110-cue show built in the test); the CI performance gate runs the timed ones on an Intel runner. NFR-24/25 stay unticked (minimum-spec hardware is not measured).

| Budget | Limit |
|---|---|
| Idle loop (every `cargo test`, virtual time) | one wake per `MAX_WAIT`, never zero-wait; no work, no sends, no plan rebuilds on a wake; empty workspace wakes at the same rate |
| Open (read, parse, validate, control state, probes, snapshot encoded) | < 1.5 s |
| One edit (command, `model_changed`, engine follow-up, next tick) | < 12 ms |
| A drop of 200 files half way down the list (one transaction of auto-numbered adds) | one edit: < 12 ms |
| Idle tick | < 1% of a core at one wake per 5 ms |
| 4x the cues | < 12x the time (linear is 4x, quadratic 16x) |
| Media watch with 2,000 files | < 1% of a core |
| Second 2,000-cue doc open | idle tick <= 3x one doc, edits <= 1.5x + 0.5 ms; install, close and each wake after either under half an audio block |
| Save As of a 2,000-cue doc into another folder (doc unchanged while it is written), another doc on its files playing | the request and each wake after it, until its files are watched from the new folder, under half an audio block; the wake that takes all the probe answers is not gated and is over it (about 2.7 ms on an M4, #768) |
| Copy media into the show folder, every file of a 2,000-cue doc (`copy_budget`) | every wake while it copies, takes its answer and points the cues at their copies (2 a wake, one undo step) under one audio block / `HEADROOM` (2.67 ms) |
| 64 stereo fading cues, 512-frame blocks | >= 10x real time; two docs <= 1.25x slower than one |

- Bookkeeping follows the edit's footprint, not the show (cue index position maps, problem facts, catalog key set, `PlanChecks` examining only touched cues, `model_changes` reading through the index). Counters pin it (`whole_show_passes`, `examined`, `walks`, `plan_builds`); do not add a per-edit or per-probe-answer pass over every cue. Priming finds cues through the cue index; its one per-pass walk is a flag test for triggers.
- Install/close and the wakes after them stay under half a block by doing work off the control thread or spreading it: the document worker resolves paths and builds the catalog's entries and probe jobs (`Indexed::prepare`; install only sends the jobs), closed docs, their watch keys and probe claims are dropped on it.
  A Save As into another folder re-spells the copy and prepares its index on the writer thread; the control thread swaps them in when the doc is unchanged since (skill `persistence`).
  The watch share takes a doc's keys (hashed on the worker), tells the watch thread of new files and lets go of a closed doc's keys, each `CHANGES_PER_WAKE` a wake, all of a doc's waiting keys at once before a watch batch with events (skill `media-files`), and a patch reported mapped recomputes no cue (skill `cue-engine`).

## Pre-show check (engine half)
`preshow_check` (`control/preshow.rs`) is built on the control thread from state it holds, no I/O: `CueEngine::broken_cues()` (folds in probes, watch, patch availability), patch resolutions, the workspace's cues, and the `warnings` list (refreshed if stale). Media is as fresh as the last probe and watch event; never re-read at request time.
  `summary.total` counts broken cues plus `system` entries that are problems (`preload_over_budget` is information); an unused patch is listed, not counted, and raises no `patch_no_device` notice.
  `system` leaves out every notice whose `patch` no cue plays on (as the patch list counts users), and a device's own notices (`DEVICE_CODES`, no `patch`) while no used patch is on that device (`devices_played`: mapping, system output's device now, resolution; a used patch with no device to name counts them all); the `warnings` list still shows both.
  The primary's `CLOCK_CODES` (lost, stalled, unrecoverable, not `outputs_dropped`) count while the workspace has any cue, as its stall stops every timed cue's clock.
  Network destinations are `not_checked` when present, `missing` when a cue names one the workspace lacks.

## References (read only when the task needs it)
- `references/feedback.md`: the mixer/stream/probe event to cue-engine input table, orphaned tails and aliases, reconciliation of lost events, mixer stage faults. Read when changing feedback handling, `control/faults.rs`, or anything that ends or fails a run.
- `references/patch-slots.md`: slot allocation, retire/resize/follow rules, default mapping, `SetPatchMapping`. Read when touching `control/patches/`, `sync_patches`, or patch mapping.
- `references/outbound.md`: what the loop sends and when (runtime, warnings, progress, meters, log, status), the slice-plan and length plumbing. Read when adding or changing an outbound message.
