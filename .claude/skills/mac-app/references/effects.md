# Effects in the app: audio (AUD-16) and video (VID-10)

The effects tabs, the effect windows, a Fade's effects, blend modes and the mark of a cue that rings on. Messages: skill `wire-protocol`; what sounds: skills `audio-mixer` and `cue-engine`; what is drawn: skill `video`, `references/effects.md`.

## Both

- The kinds, their settings, ranges, units and defaults are the engine's (`WorkspaceStore.effects`, `EffectCatalogue` from `welcome`): no view holds a range of its own. A kind the app has no words for shows the engine's name; a plug-in (`EffectSpec` missing) is a row with its own name, no Edit, which can be moved, ticked and taken off.
- `EffectMedium` (`sound`, `picture`) says which of a cue's two lists is meant: its field of the kind, the kinds the app has words for, and `list` in the messages. `CueEffect.list`, `EffectEdits.effects(of:)`, `send` and `set` take it; left out it is `sound`.
- `CueEffect` is one entry of `kind.effects` or `kind.picture_effects` as raw JSON, so keys the app does not know are kept. A dotted key (`band_1.gain`) is a nested object. `EffectText` writes and reads values (`1.2k`, a comma, the unit after the number).
- `EffectEdits` (one per inspector and per template pane) sends every edit (`edit_effects`) and lays those not answered yet over the model (`effects(of:)`), so a control never jumps back. One drag is one `coalesce` key and one undo step. In Show Mode it sends nothing.
- `EffectListView`, `EffectAddMenu` and `EffectParamControl` (a slider with a scrubbing box, a tick or a pop-up) serve both sorts.

## Audio
- The tab `audioFx` is last on Audio, Mic and Video cues with sound (`InspectorAudioFx.swift`, `CueEffectsPanel`): the add pull-down (`effect-add`, off at the most a cue may hold) beside `EffectListView`: rows `effect-row-N`, `effect-row-on-N`, `-edit-N`, `-remove-N` (N from 1). An add opens the new effect's window. A row is dragged by its body; a line shows where it lands.
- An effect's window (`EffectWindowController`, floating, hidden with the app; one per cue and effect, `EffectWindows`): the graph over the settings. A setting is a slider with a scrubbing number field, a tick or a pop-up (`effect-param-<key>`, its slider with `-slider`). `EqGraph`'s handles drag frequency and gain; an off band dragged is ticked on.
  - It closes when its cue or effect goes (delete, undo, another client, the workspace closing). A value typed and not entered is taken as it closes, and by Close, Quit and Show Mode (`commitTyping`).
  - Show Mode on lets go of a drag under way (`letGo`) and greys every control; the window stays to be read.
  - While it is key it is one of its workspace's windows for every key, as the popped-out inspector is (`WorkspaceWindowController.ownsKeys`): GO, the key map's transport keys, cue hotkeys and the menu commands act on that workspace, also in Show Mode. A template pane's effect window belongs to the settings window, where they do not.
  - No box has the caret as the window opens, and Return, a tick, a pop-up, a slider or graph press and a drag on a box leave none. Only a box being typed in keeps its keys. Esc in a box puts the stored value back and, as everywhere, is also the panic.
  - A typed comma is a decimal point; thousands as in `1,500` are read as such where the system's thousands separator is a comma, and refused elsewhere (`EffectText.typed`).
  - The compressor's ceiling is greyed while its limiter is off.
  - `EqResponse` copies the engine's filter maths and `CompressorResponse` its curve (keep them equal); the reverb's picture is a sketch.
- A Fade's tab (`fadeAudioFx`, `FadeRatePanel`) lists its target's effects (`FadeEffect.list`): the tick says the Fade moves it, its window holds the end values. The take button (`fade-effects-take`) copies the target's values and keeps the ticks. One the target lost stays with a note and a remove button.
- Paste Cue Properties has the effects as a category (`PasteProperty.audioEffects`): between cues with sound, and from Fade to Fade.
- Ringing on: `WorkspaceStore.tailing` (from `cue_state`). `stateMark` gives `CueStateStyle.tailing` (`Icon.stateTailing`, caution colour) to a cue that stopped and still sounds, in the list, a cart and the sidebar; its time stands (`tailStands`, kept from its last progress because the engine says `tailing` a moment after it says the cue ended) with the bar as far as it got. A cue started again beside its tail shows as running.
  - A tail counts for `anyActive`, so the row menu's Panic is offered while only a tail sounds.
- Tests: `AudioEffectsTests`; a Video cue's in `VideoCueTests`. Scenarios `effects-*` (show `Effects`; `focus` `effect-window`: the effect window opened last, drawn off screen).

## Video (`InspectorVideoFx.swift`, `EffectControlsView.swift`)
- `VideoFxPanel` is both tabs: `videoFx`, last on Video and Text cues, and `fadeVideoFx`, last on a Fade aimed at a Video or Text cue or at nothing. A column (`LevelsPanel.sideWidth`), the list, and the chosen effect's controls beside it: no windows. Not there with several cues selected.
- The cue's column: the blend menu (`video-fx-blend`, `BlendModes`, sent as `blend_mode`) and the add menu (`video-effect-add`). An add chooses the new effect.
- The list is `EffectListView(chooses: true)`: a press on a row chooses it, there is no Open button. The choice is kept per cue (`VideoFxPanel.keepChoice`): it follows its effect when moved, and passes to the one in its place when it goes. A value typed is taken first (`commitTyping`), so it goes to the effect it was typed for.
- `EffectControlsView`: name and Reset (`effect-reset`: every setting's default, one undo step) over a scrolling row a setting. Numbers that share the group `colour` are one swatch (`effect-colour`), off while a tint is sepia. It lets go of the colour panel when its cue, effect or tab is left, and the panel's colour goes only to the cue the swatch is of. A choice's words are `effect.choice.<kind>.<key>.<value>`.
- A drag of a control holds the cue it began on (`gestureHold`), sends each step and is one undo step; Show Mode ends it, and the tab stays to be read (another row can be chosen).
- In a narrow inspector the list and the controls give way down to 110 and 150 points: names are cut, buttons and boxes stay whole, the controls scroll. The help words are cut in a short one.
- A Fade's tab: `FadeEffect.pictures` lists the target's effects with the Fade's entries, then every entry the target lacks (`fade.effects.gone`, with a remove button). Rows have no box: each number has its own (`effect-fades-<key>`, `set_fade`), also a colour's three, which have no swatch there. A choice is the target's, read only.
  - A tick on an effect the Fade holds nothing for adds its entry; on an entry that is `on: false` it switches it on (`EffectEdits.setTick`). Such an entry with ticks says that it moves nothing.
  - The take button (`fade-video-fx-take`) copies the target's values, switches every entry on, keeps the ticks and drops entries the target lacks. In a relative Fade the numbers become 0, no change.
  - Relative: the controls run from minus to plus the width of the range (`EffectSpec.asAmounts`), a new amount starts at 0. The mode pop-up is on the tab too (`fade-video-fx-mode`). A number left from the other mode is shown as it is.
  - A ticked number out of the range of the Fade's mode is flagged: its box in the caution colour, a line under it saying what the Fade uses instead (`CueEffect.outOfRange`), and a word on its row.
- Notices: `video_effects_unavailable`, `_off` and `_failed` are on their cue; `video_effects_overloaded` names no cue and is one entry of the workspace.
- Tests: `VideoEffectsTests.swift` (in `VideoCueTests`). Scenarios `video-effects*` (show `VideoEffects`).
