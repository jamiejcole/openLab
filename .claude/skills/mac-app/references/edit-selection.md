# What an edit selects

- An edit belongs to the list shown when it was asked for: every selection made after the engine's answer goes through `CueEditor.selectAnswered(in:)`, which selects nothing once another list is shown (the playhead goes with a selection, so the next GO would start another cue); `beginInList` drops an edit whose list went while typed text was being saved. A New List or New Cart answered after another list was chosen is not shown (`SidebarViewController.showAdded`).
- Redo selects the cues it brings back (a redone add), so the highlighted row and the inspector agree; Undo never moves the selection: an undone delete leaves it on the cue that took it, an undone add leaves nothing selected.
- Delete's successor is chosen before the command is sent (`CueListViewController.successorOnDelete`) and selected in the same turn that draws the removal (`takeSuccessor`), so no frame has no cue selected; `CueEditor` selects it itself only if the reply came first.
