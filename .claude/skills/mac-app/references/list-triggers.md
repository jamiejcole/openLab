# A cue list's or cart's own triggers, and the list GO is on

## In the inspector
- A list or cart chosen in the sidebar (`shownCueList`) is read as a cue: `ListAsCue.cue` makes the stand-in from `CueList.settings`, and `InspectorViewController.cue`, `editCues`, `cueForEdit` and `shownIDs` give it, so every control of the Triggers tab is a cue's.
- Edits are made as a cue's (`set_cue_property` on the list's id) and `send` turns them into the list's (`ListAsCue.rewrite`: `set_cue_list_property`, a transaction's steps too). Whole values wait in `pendingWholes` by the list's id, as a cue's.
- The Triggers tab is the one tab view, holding its `triggers` item alone, over `CueListInspectorView`'s empty pane (`renderCueList`); the list's own tab bar stays. Basics, Timecode and Grid Size are the list view's.
- Basics edits name, number (one another list has is refused and put back), notes (`shownNotes`), colour, flag, load ahead and armed. A disarmed list says so beside its tabs (`disarmedLabel`), and its sidebar row is a disarmed cue's (`CueRowView.pattern`, words at half strength) with a tooltip.
- The list stays shown while the selection follows its playhead (`setSelection(byFollow:)`, Q1802); any cue the operator chooses leaves it (`leaveCueList`), what is typed going to the list first.

- A cart's own Triggers tab has a cart's words (`nameOthers`, string keys ending in `.cart`), and tooltips saying that starting it only loads its cues (Q1882).
- The release box (`InspectorEdit.releases`, Q1883) is off, with the reason as its tooltip, while the cue, list or cart has nothing to let go of: no hotkey or note-on trigger switched on (a key kept but switched off is none, as for the engine), no tile in a cart.
- The tab's columns are in a `TriggersPage`: rows higher than the tab take its margins, then scroll, with a scroller that stands there while there is more, whatever the system's setting (Q1884).

## Keys
- `cueHotkeys` and `storedCueHotkeys` give lists' and carts' keys first, then cues': the same rule refuses a key between lists, cues and the key map, every way round (Q1803), and `AppController` sends `hotkey` down and up for a list's key as for a cue's, repeats dropped.

## The list GO is on
- `WorkspaceStore.activeList` is the engine's (`snapshot.active_list`, a `playhead` with `active`). `goList`, what the app's GO fires, is that or a list the operator has gone to since (`goTo(list:)`: a list picked, a cue chosen in it, Q1801).
- A move the engine reports for a message sent before the operator's choice does not undo it (`chosenAfter`, `chosenAtSeq`, `heldActive`); a resync that says nothing new keeps it; a deleted list gives GO to the main list.
- `goTarget(from:)` is asked as the key goes down: coming to another window of the workspace goes to the list it shows (`goView`, `followKeyWindow`), staying in one leaves GO where the engine has put it. The GO button (`standbyList`) and Space in the popped-out inspector's or an effect's window fire what the GO area names.
- A list started by its own trigger takes neither GO nor the screen. A Warnings row shows its cue's list without taking GO there (`showList(takingGo: false)`).
- The view never follows GO. While they differ the GO area reads the list's name before its standing-by cue, in the caution colour (`MastheadView.show(goList:)`, `standbyList`), Load to Time acts on that cue, the footer says it with the GO area put away (`FooterBar.showGoList`) and a list window in its own footer (`syncGoLabel`) (Q1800).

- In the GO area the cue is read before its list's name (`MastheadView.elsewhere`, Q1880): the name is cut in the middle to what the cue leaves it, down to its ends; then the line is set smaller, down to its Edit Mode size, in a box that keeps its height (`StandbyField.fullFont`).
- The shown list's pointer is drawn faint (`CueRowView.isAside`, `syncPointer`) and the sidebar's row of the list GO is on has the pointer (`SidebarViewController.goElsewhere`), both from `syncMasthead` (Q1881). A cart shown marks none.

## Notices
- A notice with no cue about a list that starts itself (`ProblemText.listNamingNotices`: a MIDI clash) has the engine's sentence, which names the list, on its second line. A missed time of day (`detailQuotingNotices`) has it for a cue too: it says when it was due.
