# Layout rules AppKit does not warn about

- An `NSStackView` has no size of its own, so `setContentHuggingPriority` and `setContentCompressionResistancePriority` do nothing on one: use `setHuggingPriority(_:for:)` and `setClippingResistancePriority(_:for:)`. Which row of a filling stack takes the spare height is otherwise left to chance: the Timing & Loops timeline ran up over the inspector's tabs once the sidebar opened. `.required` hugging breaks a row's own centring; `.defaultHigh` does not.
- In an `NSGridView` whose rows align on the first baseline a cell's `yPlacement` does nothing: a cell that must fill or centre (a group's line on the Controls pages) sets its own `rowAlignment = .none`.
- A colour made with `withAlphaComponent` is fixed in the appearance of that moment; one kept by a view is a dynamic `NSColor(name:)` (`LauncherActionButton.half`).
- `TargetPathControl` with no room for even its shortened titles shows the file alone, cut in the middle to the width (`fileAlone`), never mid-letter.
- The masthead notes' hint is drawn only while notes can be typed there (Edit Mode, a cue standing by).
- An inspector page of side-by-side columns goes through `clipsAtTheBottom` (each column's top pinned), a page of one column through `fillsThePage` (`columnFiller` under its rows), and every vertical stack in one has `distribution = .fill`. A stack that may clip holds its tops no harder than its bottoms, and gravity areas leave the rows' places open (`hasAmbiguousLayout`): popped out and put back, a page then came up over its tabs.
- A table cell that is a bare `NSTextField` draws its line at the row's top: use `TextLineCell`, whose label stands in the middle.
- A scroll bar that floats over rows takes the press on a control under it: rows with controls at their right edge scroll with `scrollerStyle = .legacy`, which takes its own width (the stage editor's region table, whose titles move in with it).
- A drawing a view keeps (`WaveformView`'s `drawing`) is dropped when either side of its frame changes: a height change alone moves nothing else that would rebuild it.
- A row built as an `NSStackView` sets `distribution = .fill` (the I/O tab's `line`): with the default, gravity areas, its views stand at their own widths and which one stretches can differ from one opening to the next.
