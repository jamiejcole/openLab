# Cue kinds: control cues, GoTo, Arm, Devamp, Wait, Memo, Network, display name

## Control cues (CT-11..CT-19)
A control cue is a cue like any other. At its action start `A` (after its own pre-wait) it acts on its target as if the operator had done the operation at that moment, and its own action then completes at once (so auto-follow fires at `A`). Its continue mode applies as usual.
- The operation is dated `A`: inside the lookahead window it acts on its own sample (`StopVoice { at: A }`); late (`A < now`) it acts at `now`, except a start, which is dated `A` like any trigger so later timing keeps its schedule (the late rule then applies to voices).
- The cue is still in its action while it acts, so a trigger from its target back to it is ignored (`TriggerIgnored`); a Start cue targeting itself is such a case.
- Targets: no target, missing target, itself, or the wrong kind are static problems (`broken-and-edits.md`): broken, action never runs. The run-time checks (`NoTarget`, `TargetMissing`, `TargetWrongKind`: does nothing, timing and continue apply) remain for out-of-date static problems after a model change the binary did not signal.
- A target may be a cue list or cart: "Aimed at a cue list or cart" below. `Workspace::target` (`model.rs`, `Target`: a cue, else a list) is the one place that says what a target id names; `CueEngine::target_in` is the same by the cue index.
- Group targets use the group operations (`groups-playhead.md`): Stop/Pause/Load/Reset reach every descendant; Start starts the group in its mode. A target inside a group starts on its own; its groups do not run.

| Cue | Action at `A` |
|---|---|
| Start | Start operation on the target dated `A`: idle/loaded starts; paused resumes (whatever its option); other active: its second-trigger option; broken: `CueBroken`; disarmed target skipped as on GO |
| Stop | Stop of the target at once, its effects ringing on (`effects.md`) (QLab 5 has no fade setting on it; a stop with a fade is a Fade cue that stops its target when done) |
| Pause | Pause (a paused or idle target is left) |
| Load | Load to `load_to_time` (active target: `LoadIgnored`; broken: `CueBroken`). Negative: that long before the target's end, its nominal span (pre-wait + action, as a playlist times it, audio from `CueLengths`); an Audio or Video cue that loops forever ends after one pass (`CuePassLengths`); further back than the start or no known end (unprobed audio, an endless group): the start (QLab 5 pp. 680-681, measured 5.6.5, Q351-Q352) |
| Reset | Reset (clears broken) of the target and its descendants, which also become unplayed (first colour again, `panic-transport.md` "Played"). Does not undo Arm/Disarm. Aimed at a patch (`target_type` patch): that patch's saved levels again (`fade-levels.md` "Aimed at a patch") |
| Devamp, GoTo, Target, Arm, Disarm | below |
| Wait | nothing; action lasts its `duration`. Its post-wait is its duration whatever `post_wait` stores (`Cue::effective_post_wait`; a `PostWait` command on it sets the duration; QLab 5 p. 688, measured 5.6.5, Q350) |
| Memo | nothing; action completes at once |

A running Wait takes an edited duration (`broken-and-edits.md`); its pending auto-continue moves to the new end.

## Aimed at a cue list or cart (`list_target.rs`, Q1890-Q1900, Q1905)
Every targeting cue but a Devamp and a Target cue may be (`can_target`); a list with a number may be a Target cue's new target.
- **Start**: `list_go`, the GO of a list's own trigger (`timing.md`) dated `A`, without double-GO protection either way and without `playhead_move`. A cart: its second trigger, armed state, then its load.
  - The cue it starts is only entered in `slots` and acts in the deadline loop, after the GO that ran the Start has moved its playhead: so a Start of its own list starts the cue after itself. Never carry a start out inside `go_on`.
- **Load**: the cue standing by, with its sequence, to the time; a cart's idle cues, each to the time.
- **Stop, Pause, Reset**: `running_in` / `of_list`, each cue with a run in the list (Reset also each played, retargeted or loaded one), looked up by what has a runtime, never by walking the list. Loaded cues stay on Stop and Pause.
- **The acting cue spares itself** (`spared`) unless a group around it runs; in a Stop, Pause, Reset, a Fade's stop when done, and the second trigger and stop-others a Start sets off.
- **GoTo**: `note_go_to` and a `PlayheadChanged` with the cue the playhead has, which the binary reads as for any GoTo. A cart: nothing.
- **Arm, Disarm**: `SetListArmed { list, armed }`, an override for the rest of the call as `SetArmed` is.
- **Fade**: `fade-levels.md`.
- `list_acts()`: what the starts and loads of the last call came to, for the show log; a GO that only moved on from a skipped cue is `Skipped`, not `Go`. Nothing of it is a warning on the wire.
- Bound: `may_start_list` counts starts and loads of lists by cues at one sample, at most `LIST_MARGIN` (64) and one per list; past it one by a cue that has had its turns, or one for each cue of the list, is dropped with `ChainLimit`, told once, unless the list's second trigger would stop what plays there. Cycles that act on the cues in a list: SKILL.md, Chain bound. The chain bound alone would let a cycle read a list of 10,000 cues 10,000 times.
- A cart's room is told before each call (`set_cart_room`, the show's and the auditions'), and what the call has loaded comes off it.

## GoTo
- Moves the playhead of the target's cue list (any list, not only its own) to the target, at any depth.
- Nothing starts: no GO follows the move (QLab 5's GoTo has no such setting).

## Target (CT-18)
- Its target acts on `new_target` from then on: the engine keeps it in `temp_targets` (runtime only, `temp_target(cue)`), never in the model, so the show is not edited and a reopened show has none. Every control cue reads `acts_on` = its temporary target, else its own, when its action starts; a Fade is never given one.
- A reset of the target (`reset_tree`: an operator or Reset cue reset, also of a group around it) and Reset All drop it. Setting the saved target again drops the entry.
- A run already in its action keeps what it acted on (a Devamp's pending devamp stays with its loop); one in its pre-wait takes the new target at its action start (Q712).
- Run-time checks (stale problems, or the Target cue's own temporary target): new target gone `TargetMissing`, wrong kind `TargetWrongKind`; nothing changes. A temporary target deleted later: the retargeted cue warns `TargetMissing` and does nothing.

## Arm and Disarm
- The engine cannot change the `&Workspace`. The cue emits `SetArmed { cue, armed }` and records an override honoured for the rest of that call: a Disarm followed by a trigger of the target in the same chain sees it disarmed (action skipped, Load sends no `LoadVoice`, GO does not enter a disarmed enter group).
- The binary applies every `SetArmed` to the model before the next `handle`; each call starts by dropping all overrides, so the model rules, including an operator edit of `armed` made right after.
- Only the target changes (a group's children keep theirs). A running target keeps running; the change applies to its next action. Arming an already armed cue (as the engine sees it) emits nothing.

## Devamp
- "Start next cue" is the Devamp cue's continue. On an armed Devamp cue it replaces its continue mode: the next cue starts once, when the loop is left, never also at the Devamp cue's action start, and its post-wait is unused. For the playhead, GO on it moves the playhead onto the cue it will start (it stands by until the loop is left and stays under the playhead when it starts; a chain reaching the Devamp cue stops there too).
- Without start-next-cue, or on a disarmed or broken Devamp cue, its own continue mode applies as usual, also for the playhead. A broken Devamp cue sends no devamp, so start-next-cue never fires.
- Modes (`devamp_mode`): `current_slice` leaves whatever loop the audio target is playing and goes to the next slice; `looping_cue` leaves the cue's own loop.
  - No whole-cue play count exists: a cue without slice markers loops as a whole through `last_slice_play_count`, and both modes leave that.
  - A play count is `PlayCount`: `Times(n)`, `Endless` (until devamped) or `Skip` (the slice is not played; QLab's count 0). A devamp leaves the loop for the next slice that plays; skipped slices after it are passed over, and with none left the cue ends on the loop's boundary.
  - With slice markers every loop is a slice's, so `looping_cue` does nothing but warn `DevampIgnored { cue: target }` (nothing pending, so start-next-cue never fires and a later devamp can act). A looping playlist is devamped the same in both modes; the `Devamp` second trigger acts as `current_slice`.
- Audio or Video target that is playing (in its action with a started voice; not paused, stopping or broken; a Video cue's slices are its `timing`'s, and the binary carries the devamp out on its picture's plan): emits `DevampVoice { cue, run, at: max(A, now, voice start), stop }` (`stop` = stop target when slice ends). Answers:
  - `DevampScheduled { at: L }`: the voice leaves its loop on `L`. With start-next-cue the cue after the Devamp cue (looked up as for any continue when it fires) starts exactly on `L`: a deadline, inside the window on `L`, late at `now` otherwise. The target plays into its next slice (or ends there with `stop`) and completes on its end report.
  - If the target's end arrives before that deadline ran (ended at `T <= L`), the next cue starts on `min(L, T)`: it never waits past the end of the cue it follows.
  - The slice under way at the GO (`DevampWait::sent`) decides, not when the audio side answers. The target's end before any answer (GO in a cue's last blocks; its known end is carried out a lookahead ahead), or a `DevampIgnored` that comes after the loop has ended, is judged by `loop_left`: from the cue's end back through its slices (model, one-pass length, rate).
    - In a loop then: the next cue starts once, on the sample that loop ended, also with an outro of a few ms after it. Not in one: `DevampIgnored`, nothing starts. An answer after the end is stale. Held by a pause as an answered one.
  - A Devamp fired after that end was carried out but before its sample (`CueEngine::ended_ahead`, until `now` gets there; dropped by a stop, reset, panic or device loss) goes by the same rule and sends nothing. From the end's own sample on the target is not running.
  - `DevampIgnored` (nothing to leave: the slice under way does not loop (C-D3), no slice table): `DevampIgnored` warning, no next cue.
- One devamp at a time per voice: a second while one is pending sends nothing and warns `DevampIgnored` (the audio side would ignore it, and its answer could not be told apart).
- Pause: a pending devamp survives a pause of its target. On resume it is sent again for the fresh run (dated on the resume), any known `L` is forgotten and the next cue starts on the new answer's `L`. Answers for the paused segment's id are stale.
- A Devamp fired at a target paused in its action is kept: neither ignored nor taken for a resume. The cue stays paused, nothing is sent to the paused segment, and the devamp is pending like one sent before the pause.
- The resume then sends one `DevampVoice` (fresh run, dated on the resume, right after `ResumeVoice`), so no command for the voice is dated before an earlier one. The cue finishes the pass it was paused in, then leaves the loop. A second Devamp meanwhile is `DevampIgnored`; a stop or reset of the paused target drops it.
- A stopped, reset, deleted or broken target cancels a pending devamp and its next cue.
- Looping playlist, running (not stopping): finishes its current child and completes instead of moving on or wrapping; its continue applies (auto-follow unless a child broke at run time) and start-next-cue starts the next cue on the same sample. A paused playlist completes when its child completes after the resume. "Stop target when slice ends" makes no difference.
- Group that is not a looping playlist, or already devamped: `DevampIgnored`. Target not running (idle, loaded, pre-waiting or paused in its pre-wait, stopping, broken): `TargetNotRunning`. Other kind: `TargetWrongKind`.

## Network cue (core side)
- With no duration (`send.duration` 0) the action has none: at action start it emits `Action::SendOsc { cue, at, destination, address, args }` and completes at once, so pre-wait, post-wait and continues behave as for a Memo. `at` is the sample the action started on (OSC is not sample accurate). An untimed fade sends its end values.
- With a duration (`Act::Resend`, `cue_engine/send.rs`): the action lasts it, like a Wait (timers, countdown, auto-follow on its end, load to time skipping the messages before the loaded point), and its run holds a `NetRun` whose next message is one of the run's deadlines (`Run::send_due`, in `next_deadline`).
- `advance` sends each message due up to the horizon (`sends_on` / `send_next`), outside its step guard; a deadline already behind `now` is skipped unless it is the last one missed, so a late tick never sends a burst. No deadline while paused or stopping, and the `NetRun` is dropped when the action ends. Message values and timing: skill `osc` (`references/network-cue.md`). Not added to `run.duration`, so edits never retime a running one.
- Only an armed cue with no problems emits it. Disarmed: skipped like any disarmed cue. Broken: skipped for its problems.
- Delivery is never the cue's business: it is complete when handed over and a failed send is a warning from the binary. With network output disabled `SendOsc` is received and dropped; the cue still runs, completes and continues.
- Send now: `Input::Preview { cue }` on a Network cue emits one `SendOsc { at: now }` (`NetworkSend::single_message`: a timed cue's first message, an untimed fade's end values) and nothing else: no preview state (`is_previewing` false, no `PreviewChanged`), no cue state, playhead or continue; never `already_previewing`. With problems: `CueBroken`, nothing sent. Disarmed: `PreviewIgnored { reason: disarmed }`. Output disabled drops it.
- Sending rules, limits, workers, host look-ups and "never break for an unresolved host": skill `osc`.

## MIDI cue (core side, CT-31)
- An untimed MIDI cue emits one `Action::SendMidi { cue, at, patch, bytes }` (`MidiCue::single_message`) at action start and completes as an untimed Network cue does; a voice fade over a duration runs as a timed Network cue (`Act::Resend`, `Payload::Midi`), sending a value only when it changed and always the last. Preview sends its single message the same way, with no preview state.
- Problems: `midi_patch_unset`, `midi_patch_missing`, `midi_device_missing` (the binary's `Input::MidiOutputs`, none before the first) and `midi_sysex_invalid`. Device, matching and overrides: skill `midi`.

## Video cue (core side)
- Its picture is a voice: GO, load, load to time, pause, resume, stop, panic and the second-trigger options emit the same voice actions as for an Audio cue (`LoadVoice`, `StartVoice`, `PauseVoice`, `ResumeVoice`, `StopVoice` with the panic fade).
- The binary plays a Video cue's voice on the stage host, not the mixer; level actions for it (`Ramp`, `DuckVoice`) act on the sound of its movie's audio track, when it has one (skill `video`, Sound; the levels are its `sound.levels`, read through `CueKind::levels()`).
- Its length comes from the binary as for audio (`ActionLength`, `CueLengths`): a video file's length, a still's typed `duration`, none for a still without one (it runs until stopped).
- Problems: `no_media`, `media_missing`, `media_unsupported` from the media status of its file (shared with Audio cues on the same file), `no_stage` when its stage is none, `stage_missing` when the stage is not in the workspace (a change to the stage ids rebuilds every cue's problems).
- A picture that fails mid-show is `ActionFailed { decode_failed }`: only that cue breaks.
- A Fade cue may target it (it fades its sound's levels as an Audio cue's; a cue without sound has no voice to fade) and so may a Devamp cue; preview is a timed one: its run id is the preview's own, the binary tells the action's length (`ActionLength`) and the preview ends that long after its start, less what it had played before a Pause All (a still with no duration stays until stopped); the show run of the same cue ending leaves its preview's picture alone, and Panic fades it as any preview.
- Its sound's patch problems (`no_patch`, `patch_missing`, `device_unavailable`) count only while the binary has told its file has sound (`Input::MediaSound`).

## Text cue (core side, CT-05)
- A still picture of its text, shown until stopped: GO, stop, panic, fades and previews are a still Video cue's (`Act::Voice`; the binary plays it on the stage host, `control/pictures.rs` `plays`). No length (`CueLengths` none), no sound, no file, nothing probed.
- Problems: `no_stage`, `stage_missing` as a Video cue's; `missing_font { font }` while the binary has reported the font missing (`Input::FontStatus { fonts: [(name, missing)] }`, from the stage host's `check_fonts` answer; a font never reported counts as there); `invalid_size` from `TextStyle::size_invalid` (width and line count alone: never true for a picture that would play).
- A Fade cue targets it: its picture values move (opacity, position, scale, rotation) and "stop target when done" stops it; it has no levels (`CueKind::levels()` none), so only its picture values are candidates (`fade.rs`).
- Its geometry edits follow while it is up (`live_levels.rs`); its text and style are read when it starts.

## Timecode cue (core side, CT-33)
- Rates, frame indices and labels live in `timecode.rs` (`TimecodeRate`): an index counts frames at the nominal rate with the dropped labels of a drop-frame rate left out, so every index has a label; `label`, `parse`, `frame_of`, `seconds_between` and `end_for` convert.
- It runs as a voice (`Act::Voice`): the binary streams its LTC and the voice ends one LTC bit after the last frame sent (the one before the exclusive end frame; the closing edge lets a reader read that frame, `TimecodeRate::sounding_seconds`), which completes the cue.
- A Timecode cue's group span reads that time from its frames. With no end its voice loops (labels wrapping at midnight) and the binary tells no `ActionLength`: it runs until stopped, its progress has no remaining time, and a group's span has no end. It has no levels and no Fade can target it.
- Problems: `no_channel` (channel 0), `channel_missing` (beyond the patch's outputs; the problem facts rebuild when a patch's output count changes), and an Audio cue's `patch_missing` and `device_unavailable`.
- The `Duration` property sets its end frame (refused unless finite and 0 to 24 h; 0 is no end; the inverse is the whole kind).
- `set_property` relabels a frame a rate edit did not set itself (`TimecodeRate::relabel`: the label kept, frames clamped to the second, a skipped drop-frame label moved on); `clamp_kind` and `clamp_new_cues` then keep both within the day and store an end at the start as none. An end before the start is a validation issue, so every edit path refuses it and load drops it with a warning.

## Display name
`Cue::display_name`: the stored `name` if non-empty; else for an Audio or Video cue with media, the file name with its extension (last `/`-separated component of the stored `MediaRef`, as stored: no case or Unicode-form change; a backslash is a file-name character); else empty.
A Text cue with no `name` shows its text's first line, at most 64 characters (`text_cue_name`). A Timecode cue with no name shows its start frame's label (`1:00:00:00`, `1:00:00;00` for drop frame).
Assigning or relinking a file never writes `name`, so a named cue keeps its name and an unnamed one follows the file. OSC `/cue/{n}/name` returns the stored name. Shared fixture `engine/fixtures/display_name.json` is used by the Rust and Swift tests.
