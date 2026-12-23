# Audio effects in the app (AUD-16)

The effects tab, the effect windows, a Fade's effects and the mark of a cue that rings on. Messages: skill `wire-protocol`; what sounds: skills `audio-mixer` and `cue-engine`.

- The kinds, their settings, ranges, units and defaults are the engine's (`WorkspaceStore.effects`, `EffectCatalogue` from `welcome`): no view holds a range of its own. A kind the app has no words for shows the engine's name; a plug-in (`EffectSpec` missing) is a row with its own name, no Edit, which can be moved, ticked and taken off.
- `CueEffect` is one entry of `kind.effects` as raw JSON, so keys the app does not know are kept. A dotted key (`band_1.gain`) is a nested object. `EffectText` writes and reads values (`1.2k`, a comma, the unit after the number).
- `EffectEdits` (one per inspector and per template pane) sends every edit (`edit_effects`) and lays those not answered yet over the model (`effects(of:)`), so a control never jumps back. One drag is one `coalesce` key and one undo step. In Show Mode it sends nothing.
- The tab `audioFx` is last on Audio, Mic and Video cues with sound (`InspectorAudioFx.swift`, `CueEffectsPanel`): the add pull-down (`effect-add`, off at the most a cue may hold) beside `EffectListView`: rows `effect-row-N`, `effect-row-on-N`, `-edit-N`, `-remove-N` (N from 1). An add opens the new effect's window. A row is dragged by its body; a line shows where it lands.
- An effect's window (`EffectWindowController`, floating, hidden with the app; one per cue and effect, `EffectWindows`): the graph over the settings. A setting is a slider with a scrubbing number field, a tick or a pop-up (`effect-param-<key>`, its slider with `-slider`). `EqGraph`'s handles drag frequency and gain; an off band dragged is ticked on.
  - It closes when its cue or effect goes (delete, undo, another client, the workspace closing). A value typed and not entered is taken as it closes, and by Close, Quit and Show Mode (`commitTyping`).
  - Show Mode on lets go of a drag under way (`letGo`) and greys every control; the window stays to be read.
  - Edit > Undo acts on its workspace while it is key; GO and the cue keys do not, Esc panics.
  - `EqResponse` copies the engine's filter maths and `CompressorResponse` its curve (keep them equal); the reverb's picture is a sketch.
- A Fade's tab (`fadeAudioFx`, `FadeRatePanel`) lists its target's effects (`FadeEffect.list`): the tick says the Fade moves it, its window holds the end values. The take button (`fade-effects-take`) copies the target's values and keeps the ticks. One the target lost stays with a note and a remove button.
- Paste Cue Properties has the effects as a category (`PasteProperty.audioEffects`): between cues with sound, and from Fade to Fade.
- Ringing on: `WorkspaceStore.tailing` (from `cue_state`). `stateMark` gives `CueStateStyle.tailing` (`Icon.stateTailing`, caution colour) to a cue that stopped and still sounds, in the list, a cart and the sidebar; its time stands (`tailStands`, kept from its last progress because the engine says `tailing` a moment after it says the cue ended) with the bar as far as it got. A cue started again beside its tail shows as running.
- Tests: `AudioEffectsTests`; a Video cue's in `VideoSoundTests`. Scenarios `effects-*` (show `Effects`; `focus` `effect-window`: the effect window opened last, drawn off screen).
