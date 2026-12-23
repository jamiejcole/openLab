# A cue list's or cart's own triggers, and the list GO is on

## In the inspector
- A list or cart chosen in the sidebar (`shownCueList`) is read as a cue: `ListAsCue.cue` makes the stand-in from `CueList.settings`, and `InspectorViewController.cue`, `editCues`, `cueForEdit` and `shownIDs` give it, so every control of the Triggers tab is a cue's.
- Edits are made as a cue's (`set_cue_property` on the list's id) and `send` turns them into the list's (`ListAsCue.rewrite`: `set_cue_list_property`, a transaction's steps too). Whole values wait in `pendingWholes` by the list's id, as a cue's.
- The Triggers tab is the one tab view, holding its `triggers` item alone, over `CueListInspectorView`'s empty pane (`renderCueList`); the list's own tab bar stays. Basics, Timecode and Grid Size are the list view's.
- Basics edits name, number (one another list has is refused and put back), notes (`shownNotes`), colour, flag, load ahead and armed. A disarmed list says so beside its tabs (`disarmedLabel`), and its sidebar row is faint with a tooltip.
- The list stays shown while the selection follows its playhead (`setSelection(byFollow:)`, Q1802); any cue the operator chooses leaves it (`leaveCueList`), what is typed going to the list first.

## Keys
- `cueHotkeys` and `storedCueHotkeys` give lists' and carts' keys first, then cues': the same rule refuses a key between lists, cues and the key map, every way round (Q1803), and `AppController` sends `hotkey` down and up for a list's key as for a cue's, repeats dropped.

## The list GO is on
- `WorkspaceStore.activeList` is the engine's (`snapshot.active_list`, a `playhead` with `active`). `goList`, what the app's GO fires, is that or a list the operator has gone to since (`goTo(list:)`: a list picked, a cue chosen in it, Q1801).
- A move the engine reports for a message sent before the operator's choice does not undo it (`chosenAfter`, `chosenAtSeq`, `heldActive`); a resync that says nothing new keeps it; a deleted list gives GO to the main list.
- `goTarget(from:)` is asked as the key goes down: coming to another window of the workspace goes to the list it shows (`goView`, `followKeyWindow`), staying in one leaves GO where the engine has put it. The GO button (`standbyList`) and Space in the popped-out inspector's or an effect's window fire what the GO area names.
- A list started by its own trigger takes neither GO nor the screen. A Warnings row shows its cue's list without taking GO there (`showList(takingGo: false)`).
- The view never follows GO. While they differ the GO area reads the list's name before its standing-by cue, in the caution colour (`MastheadView.show(goList:)`, `standbyList`), Load to Time acts on that cue, the footer says it with the GO area put away (`FooterBar.showGoList`) and a list window in its own footer (`syncGoLabel`) (Q1800).

## Notices
- A notice with no cue about a list that starts itself (`ProblemText.listNamingNotices`: a missed time of day, a MIDI clash) has the engine's sentence, which names the list, on its second line.
