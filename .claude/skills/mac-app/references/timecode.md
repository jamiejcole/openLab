# The Timecode cue in the app

- Files: `InspectorTimecode.swift` (the Settings tab, `TimecodePanel`), `TimecodeSpec.swift` (`TimecodeRate`, `TimecodeSpec`).
- The tab: type (linear timecode chosen, MIDI shown disabled), audio patch, output channel, frame rate, start and end labels.
- Edits go out as `kind_fields` (`sendTimecode`); a Duration edit is `.duration(seconds)` and the engine moves the end.
- `TimecodeRate` label and frame arithmetic, drop frame included, must agree with the engine's counting; the largest index is the last frame of 23:59:59.
- A cue with no name is named by its start label (`Cue.displayName`); its Duration is `TimecodeSpec.duration`.
- The row is broken until a channel is chosen (the engine's `no_channel` problem; `channel_missing` when the patch has fewer outputs).
- The panel parses a typed label against the rate it last drew, so an edit typed before a rate change is drawn uses the old rate.
