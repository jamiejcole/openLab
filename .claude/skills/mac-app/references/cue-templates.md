# Cue templates

Settings window page Templates > Cue Templates (`CueTemplatesPane`): the type list over an `InspectorViewController` in template mode.

- The inspector shows the template as a pseudo-cue under `CueTemplates.id(for:)`; its `set_cue_property` is rewritten at the one send point into `set_cue_template_property` (a first edit prepends `set_cue_template` with the built-in default, one undo step).
  - That default is sent from the whole JSON (`CueTemplates.shownJSON`): a decoded `Cue` keeps a Group's `children` out of its `raw`, and the engine refuses a Group kind without them.
  - Only the first edit sent while the type has no template carries that step (`templateSetups`, cleared when it is answered); a second copy behind it would reset the first edit.
- A refusal is worded by `FailureText.editReason`: a `command_refused` keeps the engine's reason, any other code (a frame the engine could not read) the common words, its text going to the log.
- Every new-cue path (`CueEditor.add`, `addFiles`) builds through `NewCueKind.cueJSON(model:)`, which starts from the stored template with a fresh id, no number or hotkey, and a patch, destination, stage or target the workspace lacks replaced.
- A template has no number and no window of its own: the Number field is off, empty, and reads not applicable (`markTemplateNumber`, after every render and the lock), and the pop-out button is hidden.
- Tools > Edit Template for the selected cue's type opens the page.
- Set Default Levels on an Audio cue takes the Audio template's levels, its input levels included (none listed on the template: all at 0 dB).
- Show Mode locks the page.
