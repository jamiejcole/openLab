# Edit > Format, Paste and Match Style, group keys and the Tools group items

Rows Q1242-Q1249 and Q1281-Q1290 in skill `qlab-behaviour`.

- Edit > Format (`TextFormat.swift`, `AppDelegate.formatText`) and Paste and Match Style act on the styled text being edited: the Text tab's area (`TextEditorView`) or a cue's notes (`NotesTextView`, inspector and masthead).
  - With characters selected an item restyles those (`SelectionFormat` in `StyledText.swift`); with none in a Text cue it restyles the cue's own style; the alignments are always the cue's, and off in notes.
  - Format is off elsewhere and in Show Mode (a greyed item's key is swallowed, no beep). Copy Style and Paste Style go through `TextStyleBoard`.
- Styled parts are core's `TextRun`s as JSON: `StyledText.runs(of:base:)` reads them from the field's text against its `TextBase` (the cue's style at the preview zoom, or the notes size), `StyledText.attributed` lays them back.
  - Both fields are rich text and are re-laid from their runs after every change, so a paste keeps only what a run holds.
  - The Text tab sends `text` and `runs` together (typing merged, a Format item its own undo step); notes send `{value, runs}` when the edit ends. Compare runs with `StyledText.canonical` (the engine's whole numbers come back as integers).
- The colour panel's target is `SelectionColour.shared` (it outlives every window: the panel keeps no reference, and a rich text view taking the keys sets the panel's colour, which sends its action). It acts only for the view holding the keys and only on a colour that differs from what is drawn.
- `>` and `<` (`CueListViewController+Groups.swift`, `AppController.expandCollapseKey`) open or close every group with the list focused and no field being edited, also in Show Mode (viewing).
- Tools > Highlight Related Cues: per workspace in `UserDefaults`, drawn as the grey `CueRowView.isRelated`. Find's matches are the yellow `isFound` (`setFound`, from `recomputeFind`; cleared by `closeFind`), which wins over grey on one row; a selected row keeps its selection colour. A target inside a closed group has no row, so nothing is tinted until it opens.
- Tools > Shuffle Order of Cues in Group: `CueEditor.shuffleChildren`, one transaction of `move_cue`, shown for one Playlist group only.
- Tools > Open Target File in External Editor: one Audio or Video cue whose file is present, opened as the row menu does. It sits above Show Cue’s File in Finder, with Find Missing Files under that, in QLab's order.
- Tools menu: Take Levels from Target, Take Geometry from Target and Paste Fade Shape act on the selection as the Fade inspector buttons and the paste sheet row do (`WorkspaceWindowController+Paste.swift`; a Video cue takes a fade's lengths and curves only, having no shape of its own).
  - Revert Fade Changes (shift-cmd-R) sends `revert_fade` for each selected Fade, Show Mode included; a refusal beeps and logs.
- The Levels tab title of an Audio or Video cue carries a grey dog-ear (`InspectorTabButton.isMarked`) while any unmuted crosspoint is above silence, the default diagonal included; a Fade's never.
- `>` and `<` (`setAllGroups`, Q1246) move the highlight to the outermost closed group around a hidden cue and tell the inspector (`onSelectionChange`), never the engine. A group closed by its triangle leaves nothing selected; either way the playhead stays on the cue inside and GO starts that cue.
