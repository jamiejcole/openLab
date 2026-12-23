# Cue lists in windows of their own

- The same `WorkspaceStore`, with a `CueListViewController` and `CueEditor` of its own (own selection and scroll), no toolbar, no inspector, and a footer holding only a list menu and, in Show Mode, the words SHOW MODE. A list that already has a window is fronted, not opened again.
- It closes with its workspace window (`closeListWindows`; one save question) and is neither saved nor restored: layout is per machine and holds only the main window.
- Keys and Edit-menu items act on the key window's list: `WorkspaceWindowController.keyList` / `keyEditor` (AppController and AppDelegate never use `cueList` / `editor` for that); `frontController` and `undoController` count a list window as its workspace's (`ownsKeys(of:)`); `perform(_:list:)` takes the list a row menu came from. GO: `goTarget(from:)`, references/list-triggers.md.
- A command of the window itself (Renumber, Select Cue, Move Playhead to Cue, Jump to Targets, the paste and Revert Fade items) takes `keyList` as it is chosen and keeps it for its sheet's answer: the playhead moved in another list would put the next GO here on the wrong cue.
- What belongs to the main window alone (Find, Load to Time, Take Levels or Geometry from Target) is off while a list window is key.
- The list's own keys (cell edits, C, F, `=`, `-`) act while the workspace's window or a list window is key (`showsCueList`), the waveform's keys also with the popped-out inspector key (`ownsKeys(of:)`), before the cue hotkeys.
- Paste Cue Properties' sheet goes on the window of the list it came from (`promptPasteProperties(onto:in:)`, `pasteSheetHost`; closing that window cancels it). An empty list there says to add cues in the workspace window (`cuelist.empty.window`).
