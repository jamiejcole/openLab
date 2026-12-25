# Feedback, lost events and mixer faults

Mixer events, stream state and probe answers become cue-engine inputs. `StartFailed` means the voice never produced audio: the cue is skipped, its auto-follow fires, a playlist moves on. `ActionFailed` is any later failure.

| From | Input |
|---|---|
| `VoiceFinished` (current id) | `ActionEnded { cue, run, at }`; a failure instead if its stream failed (`StartFailed` if no frame was written, else `ActionFailed`), also when the engine ended the cue on its planned end long before: the cue then shows broken (skill `cue-engine`, `references/timing.md` Feedback) |
| `VoiceFinished { Faulted }` (dropped after repeated render panics or a panic applying a command) | failure with `stream_failed` (also after a pending pause) plus an `audio_fault` notice; `health` logs `faulted_voices` at `error` |
| `VoiceFinished` dated after a pending pause | forwarded (the engine ignores it while paused); record kept; the resume that follows reports `ActionEnded` with the **fresh** run on the resume sample (the mixer ignores a resume of a voice it no longer has). Only while the cue engine still holds that run (below) |
| `VoiceFinished` dated on the pause sample | nothing left to pause: handled as an end |
| `VoiceFinished` under an old id after a resume was sent | the voice ended before the resume applied: `ActionEnded` with the fresh run, dated no earlier than the resume (`ActionFailed { stream_failed }` if it ran dry on a failed stream) |
| `VoiceFinished` (`Stopped` or `OutPoint`) of a voice whose stream failed | ends as asked (no break); a `stream_failed_ahead` notice names the file (dropped if the cue broke meanwhile, its picture having failed), and the file is probed again if the poll had not asked yet (a cut file is then listed `damaged_media`) |
| `VoiceRejected` | `StartFailed { voice_rejected }` when it is the id the start was sent with (also if a pause/resume were sent meanwhile); `ActionFailed { voice_rejected }` for a refused resume, which also stops the voice still paused under its old id |
| `StreamHandle::error` (polled each tick) | the file is probed again, once per failure. A playing voice is not failed then: it plays out what its stream read and its run fails at its end (`VoiceFinished` above, `EndOfStream` with the error), so a cue plays on to damage its stream met early (`Voices::poll_streams`). A loaded unstarted voice reports `ActionFailed` at once |
| start whose stream cannot be prepared (file gone/changed, failed probe, unbuildable plan) or the mixer cannot take at once | `StartFailed` |
| `DevampScheduled` / `DevampIgnored` | `Input::DevampScheduled { at }` / `DevampIgnored` for the run the id stands for (an old id is stale); after `DevampScheduled` for the current id send the new `ActionLength` |
| `MoveEnded { moves }` | no feedback; when `moves` equals the `MoveVoice`s sent, the slots the voice moved off are free to reclaim |
| `UnderrunEnded` | no feedback; a Video cue's picture is put back by the frames missed and its run's end moved (skill `video`, Sound) |
| `Underrun` | an `underrun` notice. A starved voice does not skip what it missed, so it ends later than planned; the engine keeps the planned end (next cue on time, late tail overlaps) |
| probe answer | `MediaStatus` in one `Availability` per tick: `available` (damaged-but-playable too; damage is a warning), `missing` (`NotFound`), else `unsupported { reason }` |

- **An ended paused voice's record is kept only while the cue engine still holds its run** (`DocModel::holds_run`: a show run that is not broken, or the cue's preview).
  For a run dropped since the pause (its device was lost, and the voice is settled without the mixer's report: the device parked, or the report lost) no resume can come, so the record goes like any ended voice's. A kept record would block the cue's prime for the session.
- **Effects that ring on** after a `VoiceFinished`, and `TailBegan` / `TailEnded`: reference `effects`.
- **No feedback is dropped for its number**: one wake follows at most `ControlConfig::feedback_limit` rounds per input (`FEEDBACK_LIMIT`, 4096) and carries the rest, in order, to the next, which comes at once (`DocCx::carry`: `deferred`, dated 0), so a GO of thousands of cues with no stream left still ends. Feedback carried on for more than `MAX_CARRIES` (64) wakes in a row is taken for a loop: logged as an error and dropped.
  - The auditions' feedback is counted, carried and dropped apart from the show's.

- **No feedback before its sample**: a report dated `at` (a re-reported end on a resume sample, the end of an empty action) is held until `now > at`. Mixer events report rendered samples, so qualify at once.
- The id a voice had before its latest resume stays an **alias** until the voice is gone (an end before the resume applied arrives under it); older ids are named for one more meter read only, so many pauses keep one alias.
- **Orphaned tails**: after an underrun a voice can sound past the end the engine completed its cue on. Panic, Stop All, Hard Stop All, Reset All, hard stop (`stop` without fade) and Reset stop every such voice in their scope (whole show, or the cue and descendants): Panic with a fade ending on the panic's end, the others at once. One whose run the cue engine lets ring (`lets_ring`) is released instead, or left to ring.
  A cue failed with `device_lost` (its device lost, or its patch moved to a device that cannot play) has its tail stopped at once the same way, also in its post-wait within the block the engine completes a known end ahead. A cue's own `panic_cue` leaves the tail to the cue's own end (a later Stop All or Panic cuts it).
- Resuming a voice that had ended is reachable only for an action whose length the engine was not told (a loop).

## Reconciliation of lost events
The mixer drops events when its queue is full and counts `dropped_events`. A lost `VoiceFinished` would leave a cue running for ever. The voice-meter read (about 30 Hz, once per wake across docs) lists every voice the mixer holds, paused included; each doc checks its own started voices against it (ids are unique engine-wide).
- A started voice whose start sample was rendered before the previous read and that is **missing from two reads in a row while `dropped_events > 0`** is taken as ended: `ActionEnded` on the read's sample (`ActionFailed { stream_failed }` if its stream failed).
- A rejected voice of known length whose rejection is lost completes on its planned end if that comes before the two reads.
- A voice no meter read ever listed was never taken by the mixer; its lost report was a rejection: `StartFailed { voice_rejected }`.
- The first loss is logged at `warn`.

## Mixer stage faults
A mixer panic outside any voice is reported as `Event::StageFaulted { stage, at, disabled }` (mechanism: skill `audio-mixer`). The unit is already reset (patch to silence, master to unity). `Control::stage_faulted` (`control/faults.rs`) logs at `error` with the `faulted_stages` count and re-sends settings from the control thread's copy (`Patches`) at `now`.

| Stage | Reset (`disabled: false`) | Disabled |
|---|---|---|
| `Patch(slot)` | re-send the slot's non-zero gains (`Patches::resend`); `audio_fault` notice in the owning doc | slot **quarantined** (never freed or handed out); every voice on it stops with no fade (`Voices::fail_slot`) and its cue breaks as a faulted voice does; the doc syncs so the patch takes another free slot or is `mixer_patches_exhausted`; notice |
| `Output(o)` | nothing to send; notice in every doc | `audio_fault` warning in force in every doc (output silent) |
| `Master` | `SetMaster { 1.0 }`; notice in every doc | warning in force (bypassed at unity; levels unaffected) |
| `Meters` | logged only | warning in force (meters stop) |
| `Mixer` rebuild | every slot's gains and the master (`Patches::rebuilt`); quarantined slots free again; warnings cleared; notice in every doc | none |

- A stage that keeps faulting is logged and told at most once a second of sample time; settings are re-sent every time, and a disabled unit is always told.
- **Lost fault reports**: `health` compares the mixer's `faulted_stages` as read at the previous check with reports handled; on a shortfall it logs and re-sends every slot and the master (`Patches::resend_all`, harmless). A lost *disabled* report is found from the mixer's published `disabled_units`: disabled at the previous check, still disabled now, and unknown to control, is logged and answered as if reported (`lost_disabled_reports`).
