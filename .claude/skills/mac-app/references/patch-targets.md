# Patch targets of Fade and Reset cues (CT-10, CT-15)

- A Fade or Reset cue is aimed at its cue or at an output patch (`kind.target_type`, `target_patch`). `PatchTarget` builds every aim's kind fields; the cue target is kept, so Cue again finds it.
- Inspector Target row: `targetTypePopup` first (Cue, Patch; Fade and Reset only), then, aimed at a patch, `targetPatchPopup` in the number field's place.
  - A patch the workspace no longer has is the pop-up's last item, chosen (`inspector.io.patchGone`), with `inspector.target.patchMissing` beside it.
  - With no patch in the workspace, choosing Patch changes nothing and the message line says why (`cuelist.target.noPatch`).
  - A Fade that fades none of the patch's levels yet is given the patch's main level to fade, to its cue Fade's main level (else the patch's own), so it is not broken (`PatchTarget.toPatch`).
- Option-T (`cycle_target_type`, an editing key of the map, `EditKey.cycleTargetType`) steps every selected Fade and Reset in one transaction (`CueEditor.setKindFields`); a cue with no patch to aim at stays and the notice says why. It is in no menu (QLab lists it only in the key map).
- Target cell: the patch's name (`cue.target.missing` in yellow when gone), refreshed on a patch upsert or delete. The Target column widens to the widest such name (`fitTargetColumn`, up to `targetMaxWidth`). T or a double-click opens a menu of patches (`showPatchMenu`, shown through `presentPatchMenu`, deferred out of the key monitor) instead of the number field.
- An unnamed patch-aimed cue has no default name (`Cue.targetDefaultName`): it is not named after the cue target it keeps.
- Show Mode: the pop-ups are off, Option-T and the menu do nothing; GO still runs.
- Tabs: Basics, Triggers, Curve and Levels. The Levels tab shows `patch_levels` on the Fade's `LevelsPanel` (`LevelSet(patchFade:)`, `patchJSON(into:)`): the main level and a device output per top box, a cue output of the patch per crosspoint row. The cue outputs' own levels (`output_db`) are not shown and are written back untouched.
  - Columns: the device outputs the patch reaches (cue output n on device output n until routed otherwise) or its routing or the Fade names.
  - A level ticked to fade starts where the patch has it now (`LevelsPanel.startLevel`, `PatchLive.level` of the overlaid patch), not silent.
- The patch editor draws the patch as it plays: `PatchLive.overlay` of `WorkspaceStore.livePatchLevels` (progress `patches`, cleared on a snapshot), so it follows a fade; the model's patch is unchanged and an edit there sets the saved level.
- Paste Properties' Levels from a Fade to a Fade carries `patch_levels` with `levels`.

# A cue list or cart as a target

- `WorkspaceModel.targetCue` finds what a target id or a typed number names: the cue, else the list or cart as `ListAsCue`'s stand-in cue with its cues as children. Whatever reads a target (cell, field, names, tabs, levels) goes through it, so a list is treated as a Group is; `model.cue` alone would read a list as a target that is gone.
- `InspectorEdit.targetRejection` judges the stand-in: a Devamp and a Target cue refuse it, every other cue with a target takes it. A field or cell left with the text it opened with sends nothing (`takeCellEdit` for every cell), never judged against what the target reads by then; one emptied clears the target though it reads empty by then (`InspectorEdit.command` `emptied`).
- The cell shows the list's number, else its name; the name too, and an empty field, while a cue has that number (`targetNumber`, Q1936; `sharedNumbers` says which cells to draw again as cues' numbers change). It, the default names and the names made from those follow a list upsert or delete (`applyModel`, through `targeters`).
- Drag (Q1901): a list's row in the sidebar (`listDragType`, never in Show Mode) onto a Target cell, outlined as for a cue; anywhere else on the list nothing is drawn or done (in the sidebar itself it moves the list: references/list-order.md). `listDropCue` goes by the point alone, the row's edges too. `draggedList` takes it only from the sidebar of the same store: workspaces made from one template have lists with the same ids.
- The press that starts such a drag must not change the list on screen: a list row selected with the button down is not shown (`tableViewSelectionDidChange`); it is when the button comes up in place (`listClicked`).
- The show button and the Tools command choose the list as its sidebar row does (`WorkspaceWindowController.choose(list:)`, Q1935); in a list window only that window's list changes.
- A Fade of a list has a Group Fade's tabs and limits.
