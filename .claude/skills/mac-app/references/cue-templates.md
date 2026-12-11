# Cue templates

Settings window page Templates > Cue Templates (`CueTemplatesPane`): the type list over an `InspectorViewController` in template mode.

- The inspector shows the template as a pseudo-cue under `CueTemplates.id(for:)`; its `set_cue_property` is rewritten at the one send point into `set_cue_template_property` (a first edit prepends `set_cue_template` with the built-in default, one undo step).
- Every new-cue path (`CueEditor.add`, `addFiles`) builds through `NewCueKind.cueJSON(model:)`, which starts from the stored template with a fresh id, no number or hotkey, and a patch, destination, stage or target the workspace lacks replaced.
- Tools > Edit Template for the selected cue's type opens the page.
- Set Default Levels on an Audio cue takes the Audio template's levels, its input levels included (none listed on the template: all at 0 dB).
- Show Mode locks the page.
