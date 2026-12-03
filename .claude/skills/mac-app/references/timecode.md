# The Timecode cue in the app

- Files: `InspectorTimecode.swift` (the Settings tab, `TimecodePanel`), `TimecodeSpec.swift` (`TimecodeRate`, `TimecodeSpec`).
- The tab: type (MIDI listed first and disabled, linear timecode chosen), audio patch, output channel, frame rate, start and end labels.
- Edits go out as `kind_fields` (`sendTimecode`); a Duration edit is `.duration(seconds)` and the engine moves the end.
- `TimecodeRate` label and frame arithmetic, drop frame included, must agree with the engine's counting; the largest index is the last frame of 23:59:59.
- A cue with no name is named by its start label (`Cue.displayName`, the Basics name field's hint); its Duration is `TimecodeSpec.duration`, nil (shown 0, End field = start label) when it runs until stopped.
- Fields commit on Return, Tab and click-away (`controlTextDidEndEditing`); Escape restores. A field shows the model's text unless text typed in it is not yet taken. Switching tabs clears the refusal line. A rate change keeps the labels.
- `problem.patch_missing` on a Timecode cue reads its own text (Settings tab); no audio patch refuses adding the cue (`edit.error.noPatchTimecode`).
- The row is broken until a channel is chosen (the engine's `no_channel` problem; `channel_missing` when the patch has fewer outputs).
- The panel parses a typed label against the rate it last drew, so an edit typed before a rate change is drawn uses the old rate.
