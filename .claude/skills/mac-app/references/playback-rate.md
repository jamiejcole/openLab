# Playback rate in the app

Rate and keep pitch on Time & Loops, a Fade's Audio FX tab, a looping cue's pass times at a rate, and pasting the rate (the engine's side: skills cue-engine and audio-streaming).

- At a rate the pass is the file's over the rate the cue plays at (`LoopPass.of(rate:)`, `WorkspaceStore.playRate`): `RateGauge` reads it from the cue's progress (file position over clock time between two reports, taken once two readings agree within 5%), seeded with the rate the run started with, so a rate edited while it plays changes nothing and a Fade's rate glide is followed (Q1362).
- The second row of Time & Loops starts with the rate box (`rateField`, `time-loops-rate`: a `GeometryField`, typed or dragged 0.01 per point, one coalesce key per drag) and keep pitch (`pitchCheck`, `time-loops-preserve-pitch`) before the built-in fades, on Audio and Video cues (a still greys both). `PlaybackRate` holds a typed rate in 0.03 to 33 as the engine does; 0, a negative or no number is refused with `timeLoops.invalid.rate` (Q1359).
- A Fade's Audio FX tab (`fadeAudioFx`, `InspectorFadeRate.swift`; ui `inspector.fade-audio-target.audio-fx`), for an Audio or a Video target or none: `FadeRatePanel`'s column (change-rate box `fade-rate` and its value `fade-rate-to`, sent as the kind's `rate` `{on, to}`; only for an Audio or a Video target, `FadeRatePanel.fadesRate`; the box keeps the state clicked until the engine's answer redraws it).
  - At the tab's foot the stop box (`fxStopCheck`) and Preview, beside an outlined area saying there are no effects (`OutlinedArea`; an `NSBox` lays views of its own over its content) (Q1360, Q1361).
- Timing & Loops (`.timeLoops`): rate and keep pitch, between Audio and Video cues either way; a cue with none stored gives 1 and off (Q1363).
