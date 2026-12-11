# Trim tab and input levels

How the inspector shows an Audio cue's trims (its Trim tab) and each file channel's input level (the Levels tab's inputs column). Behaviour rows: skill `qlab-behaviour` Q1430-Q1437. Stored fields: `docs/file-format.md` §5 audio (`levels.trim_db`, `output_trim_db`, `input_db`).

## Trim tab
- `InspectorViewController.trimLevels` is a `LevelsPanel(isFade: false, isTrim: true)`, tab id `trim`, after `levels` for an Audio cue and for a Video cue with sound (`InspectorTabs`). Several selected cues have no Trim tab (`batchTabs` keeps only `io` and `levels`), and `sendLevels` drops a trim edit while several are selected.
- It shows `LevelSet(trim:)`: `master` is the main trim and each output's level its trim (an output not listed is 0 dB, `isTrim`); mutes, gangs and crosspoints are the levels' own, so Clear Mutes and a mute from a box's menu act on the same mutes as the Levels tab, and a gang moves trims as it moves levels.
- `json(into:)` writes the trims and puts the mutes and gangs back into the levels, which keep the rest; a main trim of 0 and trailing 0 dB output trims are left out unless the cue already had the key.
- The matrix has no crosspoint rows (`inputs: 0`): a fader and a box for the main trim and for each cue output of the patch (`shownOutputs`), the cue's meters beside them (meter source `.cue`, as Levels). A trim of an output the patch no longer has stays in the set and is written back.
- The column is `trimNote` at the top, then Clear Mutes and Edit Patch at its foot (the column is at least the tab's height). No Set Default, Set Silent, Gangs or solos.
- Typed above the workspace maximum, a trim is refused: `LevelText.typedValue` reads the number before any limit, `onInvalid` shows `trim.range` in the inspector's message line and the box shows the old value. A level typed above the maximum is still held at it.
- Show Mode locks it as Levels (`isLocked`); `commitPendingEdits` and `endGestures` cover it.

## Input levels
- `LevelSet.inputs` (dB per file channel, 0 when not listed; `Slot.input(i)`) is read from and written to `levels.input_db` for an Audio or Video cue; a Fade's and a trim set's have none. `setDefaults` empties it (with an Audio template, takes the template's); `silenceAll` leaves it. Paste Properties' levels (`pasted(onto:)`) and several selected cues' mixed boxes (`mixedSlots`) include it; pasted levels are written into the receiving cue's own kind, so its trims stay (Q1494).
- `LevelMatrixView.showsInputs` (the Audio and Video Levels panel): each crosspoint row starts with the row number (`rowNumberW`) and the input level's box in the head column, under the "inputs" caption. A box is selected, typed in, dragged (never above 0 dB) and walked to with the arrow keys as the other boxes; its menu has no Mute. A Fade's rows keep only their numbers.
