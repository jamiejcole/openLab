# Workspace settings import and export, and patch drag

Files: `WorkspaceSettingsFile.swift` (the file form, reading with checks, defaults), `WorkspaceSettingsModel+Transfer.swift` (the plan of commands, apply, dropped patch), `WorkspaceSettingsWindowController+Transfer.swift` (footer buttons, menu, export, drag grip and drop view), `SettingsImportSheet.swift` (the checklist). File forms: docs/file-format.md 4.9.

- Import and Export sit in the settings footer on every page.
  - Export writes the settings (not cues or media) and works in Show Mode.
  - Import offers a file, each other open workspace (`WorkspaceWindowController.otherWorkspaces`, set by `AppController`) or the app's defaults, then the checklist sheet.
- The checklist starts with nothing ticked. Up and Down move, Space ticks, A ticks all, N none. The Audio, Network, Video and OSC rows say they include machine-bound items.
- Applying is one `Transaction` of ordinary commands, so one undo step; a value the engine refuses leaves everything as it was. Patches are matched by id (updated), the rest added; ones the file lacks are removed unless a cue uses them (kept, with a note in the footer message).
  - Then each imported audio patch's mapping is set for this Mac (`storePatchMapping`, not undoable, as everywhere), and each imported route's display (`storeRouteDisplay`: a display this Mac lacks is kept, the route shows `display_missing`).
  - Video (`videoPlan`): routes first, then stages, each updated by id, added or removed; a stage a cue uses is kept; a stage's regions are set exactly as the file has them; masks never travel.
- Reading checks the file before the engine does: size bound (2 MiB), version, kinds, ranges; a bad value is dropped and named in the sheet's warning, a whole-file problem is refused with a footer message.
- Show Mode refuses Import and the patch drop (`settings.transfer.showMode`).
- A row's one grip (`PatchGripView`, the first cell of Audio and Network rows and, through `VideoSettingsPane.makeGrip`, of Video Outputs (stage) and Output Routing (route) rows, as QLab's tables have it at the left) drags the patch as a `.openlabpatch` file (a Finder folder takes it) and as `.openLabPatch` pasteboard data.
  - `PatchDropView` (the holder of the Audio and Network pages) adds a copy with a fresh id and a distinct name; a patch of the other kind is refused. Copy only: the source keeps its patch.
  - On the Video pages the same grip reorders (`onDrag`, `onDrop`) while the pointer stays in the window; it becomes the copy once the pointer leaves it (`movesRows`, `onLeave`). A copy from a grip let go on a page of its own window adds nothing (`PatchDropView.takes(from:)`), so a reorder that strays out and back never duplicates the row. Its tooltip says it moves and copies (`settings.transfer.moveOrDragTip`). Audio and Network rows do not reorder, so their grip copies at once.
  - A dropped route keeps its display; a dropped stage's regions get new ids and no route.
- Tests seam the panels and the sheet (`chooseImportFile`, `chooseExportFile`, `presentImportSheet`) and drop through `PatchDropView.accept(pasteboard)`, the code the real drop runs.
- Groups, in checklist order: General (with the autosave and backup switches and the active-cue order), Keys, OSC addresses (`osc_controls`), Cue templates, Audio, Network, Video, OSC (with the OSC and plain-text ports), Audition. `SettingsGroup.settingKeys` is the one list to extend; `checkSettings` gives each new key a read check.
  - OSC addresses: every changed address is cleared before any is set, so two actions trading addresses are never refused as a repeat. Templates: each listed type is set to the file's template or reset to the built-in default (`CueTemplates.setCommand`).
  - Audition (`auditionPlan`, Windows `transfer::audition`): the file has every row, the defaults too. Its commands go last, judged by the patches and stages the step leaves: a row naming one that is not there becomes `none`, never the show's output, and the footer counts them (Q1978).
- Not covered: the autosave interval (per machine) and the Toolbox order (not part of the settings QLab exports).
