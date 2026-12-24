# Effects in the app: audio (AUD-16) and video (VID-10)

The effects tabs, the effect windows, a Fade's effects, the effects on the outputs of a patch, blend modes and the mark of a cue that rings on. Messages: skill `wire-protocol`; what sounds: skills `audio-mixer` and `cue-engine`; what is drawn: skill `video`, `references/effects.md`.

## Both

- The kinds, their settings, ranges, units and defaults are the engine's (`WorkspaceStore.effects`, `EffectCatalogue` from `welcome`): no view holds a range of its own. A kind the app has no words for shows the engine's name; a plug-in (`EffectSpec` missing) is a row with its own name, no Edit, which can be moved, ticked and taken off.
- `EffectMedium` (`sound`, `picture`) says which of a cue's two lists is meant: its field of the kind, the kinds the app has words for, and `list` in the messages. Left out it is `sound`.
- An `EffectHolder` is a cue with an `EffectMedium`, or an output of a patch (`PatchPlace`); edits, windows and refusals are its.
- `CueEffect` is one entry of `kind.effects` or `kind.picture_effects` as raw JSON, so keys the app does not know are kept. A dotted key (`band_1.gain`) is a nested object. `EffectText` writes and reads values (`1.2k`, a comma, the unit after the number).
- `EffectEdits` (one per inspector and per template pane) sends every edit (`edit_effects`) and lays those not answered yet over the model (`effects(of:)`), so a control never jumps back. One drag is one `coalesce` key and one undo step. In Show Mode it sends nothing.
- `EffectListView` (rows, or tiles for an output), `EffectAddMenu` and `EffectParamControl` (a slider with a scrubbing box, a tick or a pop-up) serve both sorts.

## Audio
- The tab `audioFx` is last on Audio, Mic and Video cues with sound (`InspectorAudioFx.swift`, `CueEffectsPanel`): the add pull-down (`effect-add`, off at the most a cue may hold) beside `EffectListView`: rows `effect-row-N`, `effect-row-on-N`, `-edit-N`, `-remove-N` (N from 1). An add opens the new effect's window. A row is dragged by its body; a line shows where it lands.
- An effect's window (`EffectWindowController`, floating, hidden with the app; one per cue and effect, `EffectWindows`): the graph over the settings. A setting is a slider with a scrubbing number field, a tick or a pop-up (`effect-param-<key>`, its slider with `-slider`). `EqGraph`'s handles drag frequency and gain; an off band dragged is ticked on.
  - It closes when its cue or effect goes (delete, undo, another client, the workspace closing). A value typed and not entered is taken as it closes, and by Save, Close, Quit and Show Mode (`commitTypingInPlace`: Save leaves the caret in the box, the lock of Show Mode takes it out).
  - Show Mode on lets go of a drag under way (`letGo`) and greys every control; the window stays to be read.
  - While it is key it is one of its workspace's windows for every key, as the popped-out inspector is (`WorkspaceWindowController.ownsKeys`): GO, the key map's transport keys, cue hotkeys and the menu commands act on that workspace, also in Show Mode. A template pane's effect window belongs to the settings window, where only Esc and the cue hotkeys act (references/press-order.md).
  - No box has the caret as the window opens, and Return, a tick, a pop-up, a slider or graph press and a drag on a box leave none. Only a box being typed in keeps its keys. Esc in a box puts the stored value back and, as everywhere, is also the panic.
  - A typed comma is a decimal point; thousands as in `1,500` are read as such where the system's thousands separator is a comma, and refused elsewhere (`EffectText.typed`).
  - The compressor's ceiling is greyed while its limiter is off.
  - `EqResponse` copies the engine's filter maths and `CompressorResponse` its curve (keep them equal); the reverb's picture is a sketch.
- On the outputs of a patch (patch editor, `PatchOutputRows.swift`): `PatchOutputRowsView` holds a `PatchOutputRowView` per cue or device output, laid out by frames.
  - A row: title over a cue output's name, the add menu (`EffectAddMenu`, the cue tab's) over the channel pop-up, and an `EffectListView` of `Shape.tiles`: side by side, dragged sideways, scrolled sideways when they do not fit (a wheel turned up or down scrolls the page).
  - A row's menus and effects are made (`fill`) when it first comes near the part in view: a patch may have 128 outputs.
  - Identifiers: `patch-editor-output-add-N`, `-output-channels-N`, `-output-N-effect-row-edit-M` (and `-on-`, `-remove-`); `patch-editor-device-...` for device outputs.
  - Pairs (`OutputPairing`): the last output, and one whose next is in another pair, cannot be set to 2 channels, and the pop-up's menu says why. It also says what a pair does to the next output's own effects (Q1850). The second output's row and its effects' windows are locked and say whose effects it uses.
  - `EffectEdits.patch` is the patch with the edits not answered yet: the editor draws from it, and a copy or Unmute All starts from it. A refusal is the editor's message.
  - The editor uses the workspace inspector's `EffectWindows`, so an output's window has the workspace's keys, is locked in Show Mode and closes with the workspace. Its title names the patch and the output, or both of a pair. It closes with its patch or output, and an undo opens none.
  - Notices about them (`ProblemText.isOfOutputEffects`: a `patch`, no `cue`; `warning.output.<code>`) name the patch, with the engine's sentence, which names the output, under them. They are listed from `warnings` alone, not as they happen, so they go once heard again.
- A Fade's tab (`fadeAudioFx`, `FadeRatePanel`) lists its target's effects (`FadeEffect.list`): the tick says the Fade moves it, its window holds the end values. The take button (`fade-effects-take`) copies the target's values and keeps the ticks. One the target lost stays with a note and a remove button.
- Paste Cue Properties has the effects as a category (`PasteProperty.audioEffects`): between cues with sound, and from Fade to Fade.
- Ringing on: `WorkspaceStore.tailing` (from `cue_state`). `stateMark` gives `CueStateStyle.tailing` (`Icon.stateTailing`, caution colour) to a cue that stopped and still sounds, in the list, a cart and the sidebar; its time stands (`tailStands`, kept from its last progress because the engine says `tailing` a moment after it says the cue ended) with the bar as far as it got. A cue started again beside its tail shows as running.
  - A tail counts for `anyActive`, so the row menu's Panic is offered while only a tail sounds.
- Tests: `AudioEffectsTests`; a Video cue's in `VideoCueTests`. Scenarios `patch-effects*` (the outputs of a patch) and `effects-*` (show `Effects`; `focus` `effect-window`: the effect window opened last, drawn off screen).

## Video (`InspectorVideoFx.swift`, `EffectControlsView.swift`)
- `VideoFxPanel` is the tab `videoFx`, last on Video and Text cues; `FadeVideoFxPanel` is `fadeVideoFx`, last on a Fade aimed at a Video or Text cue or at nothing. Both (`PictureEffectsPanel`) are two columns: a narrow one, a sixth of the tab and at least `LevelsPanel.sideWidth`, and the controls. The sixth has a priority under `windowSizeStayPut`, or it would widen a small window. No windows. Not there with several cues selected.
- The cue's column: the blend menu (`video-fx-blend`, `BlendModes`, sent as `blend_mode`), the add menu (`video-effect-add`, what the order means in its tooltip) and under it the list, down to the tab's foot. An add chooses the new effect and scrolls its row into view (`EffectListView.reveal`, on the Audio FX tab too).
- The list is `EffectListView(chooses: true)`: a press on a row chooses it, there is no Open button. The choice is kept per cue (`VideoFxPanel.keepChoice`): it follows its effect when moved, and passes to the one in its place when it goes. A value typed is taken first (`commitTyping`), so it goes to the effect it was typed for.
- `EffectControlsView`: name and Reset (`effect-reset`: every setting's default, one undo step) over an outlined area (`EffectBoard`) in which the settings scroll. `EffectSettingsView` is a row a setting: name, number box, slider; a choice's menu stands in the boxes' column.
  Numbers that share the group `colour` are one swatch (`effect-colour`), off while a tint is sepia. It lets go of the colour panel when its cue, effect or tab is left, and the panel's colour goes only to the cue the swatch is of. A choice's words are `effect.choice.<kind>.<key>.<value>`.
- A drag of a control holds the cue it began on (`gestureHold`), sends each step and is one undo step; Show Mode ends it, and the tab stays to be read (another row can be chosen).
- In a narrow inspector names are cut, buttons and boxes stay whole, and the list and the settings scroll each in its own area. A row lays itself out by hand (`EffectRowView.layout`): the buttons, then what is wrong, then the name in the room left, whole in its tooltip when cut; in the narrow list what is wrong is a second line. The rows are as wide as the clip view, by a constraint: sized by hand they kept a width from before the list was laid out.
- A Fade's column has the take button, the rate it fades (`FadeRateRow`, as on its Audio FX tab) and at its foot the stop flag and Preview. The mode is chosen on the Geometry or Levels tab.
- Beside it `FadeEffectsView` shows every effect at once, a section each (`FadeEffectSection`: name, what is wrong, its settings): `FadeEffect.pictures` lists the target's effects with the Fade's entries, then every entry the target lacks (`fade.effects.gone`, with a remove button).
  A section stays its effect's while that is listed and is moved in place, so a change of the list (another client's too) loses no typing or drag in the others. The remove button takes what is typed in any box first.
  Each number has its own box (`effect-fades-<key>`, `set_fade`), also a colour's three, which have no swatch there; a ticked number's field has the Geometry tab's colour (`tickedFill`), in a flat box as there (`GeometryField.makeFlat`: a bezelled box ignores its background colour). A choice is the target's, read only.
  - A tick on an effect the Fade holds nothing for adds its entry; on an entry that is `on: false` it switches it on (`EffectEdits.setTick`). Such an entry with ticks says that it moves nothing.
  - The take button (`fade-video-fx-take`) copies the target's values, switches every entry on, keeps the ticks and drops entries the target lacks. In a relative Fade the numbers become 0, no change.
  - Relative: the controls run from minus to plus the width of the range (`EffectSpec.asAmounts`), a new amount starts at 0. A number left from the other mode is shown as it is.
  - A ticked number out of the range of the Fade's mode is flagged by a line under it saying what the Fade uses instead (`CueEffect.outOfRange`).
- Paste Cue Properties has them as a category, the effects and the blend mode (`videoEffects`, `blendMode`): between Video and Text cues, and the effects from Fade to Fade.
- A Fade that moves nothing is told by the tabs it has that tick something (`InspectorTabs.ticking`, `ProblemText.problem(tabs:)`).
- Notices: `video_effects_unavailable`, `_off`, `_failed` and `_overloaded` are on their cue.
- Tests: `VideoEffectsTests.swift` (in `VideoCueTests`). Scenarios `video-effects*` (show `VideoEffects`).
