# OSC that edits, saves and switches Show Mode

`osc/words.rs` reads the message (`ShowWord`, `Wanted`); `control/osc_words.rs` carries it out in its turn. For operators: `docs/osc.md`, "Editing and saving the workspace". Decisions: skill `qlab-behaviour` Q2173 to Q2181.

## Must not break
- **Show Mode is judged in the control loop's turn**, by the mode in force then, never by the OSC side's copy. `restructures()` says which words are refused; a new word that changes the cues goes there. `/save` and the mode switches are not refused.
- **One message is one command and one undo step**, made as the message an app sends (`Control::client`), so `Command` checks, limits, weight, undo and saving have no second path. It goes in the show computer's history. `/delete/active` is one `Transaction`.
- **A flood never keeps a GO waiting** (test `a_flood_of_osc_edits_leaves_time_for_a_go`):
  - `Work` (one for the engine): 100 ms of edits and saves at once, then four times as long a rest as they took, on `stall_clock`; past it the message is refused with a `warning`. Mode switches are exempt, or a remote could not leave or enter Show Mode in a flood.
  - `MAX_WORDS_WAITING` (256) in the control loop's line for each listener, mode switches not counted; past it an `error` at once.
  - The duplicate window drops the same message repeated.
- **`/save` waits for no disk here**: it is the app's `save`, so the writer thread does it. A save of what is being written already joins that one (skill `persistence`).
- Rights are judged on the address and the argument count by the OSC side: a read of `/showMode` needs View, all else Edit.

## Replies
- The control loop puts what is to be told in the message's `OscAnswer` and answers its `reply` as any request. The OSC task (`Done`, `tell_done`) sends the peer's reply once the reply is ok, and only when its own copy has the edit's revision, so a remote can use a new cue's id in its next message.
- `/new` answers the id, `/move` the parent and the place, `/save` with no value once the file is durable. The others answer only an `error`.

## What each makes
- `/new` uses core's `new_cue` (`new_cue.rs`), which the Windows app uses too: the type's template, the first patches, an auto number. The playhead goes to the new cue where it can stand on it (`stand_by_new`), answered to nobody.
- `/delete/{number}` deletes cues only; lists go by id.
- Selected is the cue at the active list's playhead.

## Warnings
Notices with the sender in the engine's sentence: `osc_edit_in_show_mode`, paced for each sender by `Warned` (as network input off is, `input-off.md`), and `osc_left_show_mode`, at most one in a while (`Throttle`).

## The apps
A mode that comes from outside is on before the app hears of it, so nothing can hold it up: each app sends what is half typed first and names what is refused (skills `mac-app` and `windows-app`). Tests: `testOscShowModeKeepsTypedText` (Mac), `osc_show_mode_keeps_typed_text` (Windows). An OSC capture that waits ends with Show Mode, and never takes a mode switch (`osc_show_mode_ends_a_capture_that_waits`).
