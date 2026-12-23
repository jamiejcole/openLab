# Cue list: the open cell field and accessibility

- The open `cellEditor` is reported to accessibility as a child of the list's scroll view (`CueListScrollView.openCellEditor`), so UI tests and VoiceOver reach it by its identifier (`cue-number-editor` and so on); the outline's own children are never set: one more child there empties a UI test's view of the list, and children set by hand stay set, rows left out.
- Showing another list (`showList`) sends what is typed in a cell to its cue first; the notice that the cue is gone is only for a cue the show no longer holds.
