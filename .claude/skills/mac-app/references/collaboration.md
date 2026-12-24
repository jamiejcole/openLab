# Collaboration in the macOS app (NET-06)

The messages are `docs/protocol.md`, "Collaboration"; the show computer decides everything. The app says what is allowed, greys the rest, and words every refusal. Decisions: skill `qlab-behaviour`, Q1820 to Q1829 and Q1967 to Q1973, Q1986 to Q1992, Q1997 to Q2008 and Q2030 to Q2039.
Words here: **ours** is a show open on this Mac's engine; **remote** is one joined on another computer (`WorkspaceStore.isRemote`).

## Must not break
- **Nothing comes up on the show computer.** A join, a wrong code, a computer leaving: the Collaboration page and a log line, never an alert, a sheet or a focus change. The one question (a final delete, Cancel first, of cues or of a list) answers a key of its own operator and is cancelled by Show Mode (`endFinalQuestion`).
- **What is known to be refused is not sent** (`editRefusal`, `controlRefusal`, `noteRefusal`; all nil for ours). So nothing pressed while the link is down can happen later.
- **Space and Esc are never silent** in a remote window: they act there, or the strip says why not.
- **A path of a remote show is never opened here.** `document.path` is `:/name`, so `CueRowMenu.mediaURL` gives nil for every file of it; do not build a path another way.
- **A refusal shown is true.** `refused` sends a `RemoteRefusal` with the code it rests on; on every `rightsChanged` the strip and the list windows drop one that `stillHolds` no longer (Control given, the link back, Show Mode left). One about a single press (too late, a file) stays its 12 s. A refusal for a missing right says to have it ticked on the show computer.
- **While the link is down nothing looks current** (`isLinkDown`, `isStale` on the cue list, cart, masthead and sidebar): dimmed to `RemoteStrip.staleAlpha`, state marks and progress grey (`stateMark`, `durationProgress`), the playhead an outline, the dots of a stopping cue still.
- Closing a remote window never closes, stops or asks about the host's show.

## Pieces
- `Engine/RemoteShow.swift`: the three refusals, `refuses(_:)` (says why, true when refused), `refusesFiles`, `sharesEditing`, and `RemoteText` (all words by `ErrorCode`, `collab.refused.<code>`; `FailureText` asks it first).
- `WorkspaceStore`: `remote`, `joined` (known from the join, before the first `remote_show`: nothing is allowed until it comes), `collaboration` (ours), `rightsChanged` (sent after the new values are held), `refused` (words for the window).
- `EngineClient.waitsForAnotherComputer`: a remote connection has no request deadline; a slow link must not read as our engine gone.
- `EngineSession`: `joinShow` (not in the document-request row), `left`, `remoteShowEnded`. A remote store goes on its own `closed`, not when the `workspaces` list drops it, as the list can overtake the reason. After an engine restart it is joined again by address (`startRejoins`, `rejoin`), never reopened from an autosave, its link shown as down until then (`WorkspaceStore.loseLink`), each on its own: one that does not answer holds up no show of this Mac, whose reattach goes on beside it.
- `WorkspaceWindowController.applyLocks` is the one place that locks a window: Show Mode, and for a remote its rights and link. `isEditLocked` (not `isShowMode`) guards an edit; `isShowMode` guards layout only. A new lockable view goes there.
- View alone leaves notes and the flag open: `InspectorViewController.notesOpen`, `CueEditor.begin(notes:)`, `areNotesLocked`. Notes half typed when they lock go to the notes file (`keepTypedNotes`). A cue list's or cart's own notes and flag take Edit (`cueNotesOpen`).
- `RemoteStrip`: the strip over a remote window (whose show, or the link down) with the last refusal at its right for 12 s, also a show-log line.
  - A lost link's message stands whole and the refusal gets the room left, or none; with the link up it takes at most three quarters. A long computer name is cut in its middle, never the words after it (`place`, by frames). The footer has the rights (`rightsLabel`), its mode switch and gear off. A list window shows a refusal in its own footer when it has the keys.
- `AskStrip`: whether a new computer may join, over the footer of the show's window and on the Collaboration page (which is in front while the code is read out). Never an alert or a sheet: a show runs on whatever is asked.
  - Its buttons refuse the keys and are off for `settles` after it comes or the asker changes, so no click under way answers for another. Its place is where nothing of the GO area or the list's rows moves. One question at a time, the others counted.
  - It asks about joining alone. What a joined computer may not do is refused there (`collab.refused.*`), and nobody here is asked.
- `OthersCell`: who else has a row's cue selected, a last column of the cue list that is there only while `othersHere` (`CueListViewController.othersChanged` adds and removes it). It is not in `CueListViewController.columns`.
  - `WorkspaceWindowController.tellSelection` tells the others what is selected in the window with the keys: only while there are any, when it changed, one telling at a time. `selectionMoved` and `othersChanged` of the store call it.
- **A GO starts the cue that was seen.** `WorkspaceStore.seenHead` holds the cue that stood by before another computer moved the playhead, for 0.3 s, then the cue it is on; `AppController.go` sends `goFrom` it, so that the engine need not guess. Any move or GO of the operator's own ends that (`playheadPressed`), or a click and Space would start the cue before the one clicked.
- `ShowFilesWindowController` (`WorkspaceWindowController.showFiles`, opened by `chooseShowFile` from every way to choose a cue's file, list windows included): the show computer's `show_files` in a window laid out as Find Missing Files, never an open panel. `filesRefusal` says why nothing can be chosen (Edit, Show Mode, the link, no show folder); it greys Choose (`syncFileButtons`, its tip) and the open window alike.
  - A list that could not be used for a while (`isStale`) is read again before it can be. The choice is an ordinary `media` edit with the path as listed: the show computer checks it again, and `file_outside_show` then means that the file has gone since.
  - Lengths come from `mediaDurations` of the cues that have the file; nothing is asked for them.
- `CollaborationPane` (Settings, Collaboration): works in Show Mode, as letting someone go must not wait. Its address and code stand at the page's left edge in a grid with a fixed first column; with a problem and no code, the problem takes the code's row. A port that cannot be had is named out of the engine's words ("port N", "in use"), with what to do. Names in the list take the room the other columns leave (`fitNames`).
- While the show computer's operator is asked, Connect to Show says so and its Connect button is Cancel, without Return; closing the window gives up too (`cancelJoin`).
- `ConnectWindowController`: the row of the shows menu keeps its place while hidden, so the fields never move; a computer that does not answer is named by its address with what to check (`connect.noAnswer`). Not modal; off while a show of ours is in Show Mode (`connectBlocked`).
  - Shows on the network: while the window is up it asks the engine every `lookSeconds` (`startLooking`, `find_shows`), which is what keeps the engine looking; closing it ends that. The engine does the finding, never Network.framework here.
  - The chosen show is known by its tag and address (`FoundShow.entry`), never by its row or the tag alone, which anybody can repeat; it goes with any other address typed. A list that has not changed is not drawn anew, so a click under way stays on its row.
  - `foundHeight` is the list's whatever is in it, so the fields under it never move. `foundLabel` says how the search goes while there is none.
  - macOS 15 asks on this Mac the first time (`NSLocalNetworkUsageDescription` and `NSBonjourServices` in `project.yml`, checked by `verify-bundle.sh`); refused, nothing is found, and the line says where to allow it.
- `AppController+Collaboration`: `leave`, `remoteInFront` (Esc acts there beside every show of ours, by a `transport` panic of its own; its order with other presses: references/press-order.md), `remoteShowEnded` (a floating alert that takes no keys; with a show of ours in Show Mode a footer line there instead).
- The engine is started with `--collaboration <Mac name>` (`shippingArguments`).

## Where a remote show differs
- The selection moves no playhead; a press in the status column does, with Control. View > Playhead Follows My Selection (`followsHere`, only in such a window, needs Control, never kept) has the two follow each other: `locksPlayhead` is the one answer for both kinds of show. `endFollowing` ends it with the right or the link; Show Mode only rests it. The footer says it after the rights.
- Cue hotkeys, Show Mode, workspace templates, Save As, Find Missing Files, copying media and live fade preview are the show computer's: greyed, or refused with the reason.
- Workspace Settings and the patch, stage and route editors open, with View alone to be read. `RemoteLock` greys what is off: all of a page about the show computer (`SettingsPage.isTheComputers`), all of any without Edit, and always the controls that name its devices, displays or disk. Each page and editor calls `lift` before it draws and `put` after, and draws again on `rightsChanged`; a new control about that computer goes into its `theirs`.
  - The line at the foot says why (`RemoteText.settingsNote`). What is typed when they lock is dropped, never sent (`lockForRights`).
  - Nothing of this Mac is shown in place of that computer's: `WorkspaceSettingsModel.refreshRemote` asks only where the patches play, `refreshRemoteOutputs` only the routes' displays, by name. Both are asked every 3 s while the window shows (`followElsewhere`), as the show computer does not tell them by itself.
- Save needs Edit and a show that has a file. A cue's file is chosen from the show's folder (`ShowFilesWindowController`, below); a drop is refused (`refusesFiles`); a file from outside that folder cannot be cleared (`clearRefusal`), as it could not be chosen again; the file is named, a picture is its named outline (`previewLabel`).
- Its stages, status, overrides and logs never feed anything about this Mac (backstop, Override Controls, Logs page).
- Cues with files copied from it are not pasted into another show (`isForeignFiles`).

## Tests and shots
`RemoteShowTests` runs the app on two real engines over the loopback, a test for each flow named by what the operator does.
The six ways a file is chosen, or not, are `testFlowA…` to `testFlowF…`, those of asking first `testAsk1…` to `testAsk5…` (elsewhere `share` switches it off), who has what selected `testDots1…` to `testDots3…`, following and GO `testLock1…` to `testLock3…`, Workspace Settings `testSettings1…` to `testSettings8…`.
Scenarios `ask-to-join`, `selection-dots`, `remote-show*`, `settings-collaboration*`, `connect-to-show*` use the `receive` step (an engine message given to the store), the `connect` and `remote-ended` focuses, and `find_state` (Connect to Show finds none, its search in the state named).
`Computer(name, finder:)` with one port for two lets them find each other over the loopback; without it an engine under test finds nothing.
