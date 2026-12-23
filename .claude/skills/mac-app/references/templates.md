# Workspace templates (WS-05) in the Mac app

The engine lists, saves, renames, deletes and reads templates (docs/protocol.md "Workspace templates"); the app never reads the Templates folder. Code: `TemplateCenter.swift` (listing, requests, which window is up), `TemplateWindows.swift`.

- File: the chooser (`menu.file.newFromTemplate`, Shift-Command-N), the save sheet (`menu.file.saveAsTemplate`), and a submenu with the templates (filled when it opens) and the manager (`menu.file.templates.manage`). The settings' Templates category has a page (`workspaceTemplates`) whose button opens the manager. Launcher: a Templates tab, the manager's button, and a bottom button.
- Our words differ from QLab's (its menu titles are not ours to copy): keep them so, in every string.
- The chooser and the manager have no text field: they are floating `NonKeyPanel`s, so the workspace keeps GO, Space and Esc. Never make them able to become key. Delete asks with a `FloatingAlert`.
- `TemplateCenter.present` shows all three with `orderFrontRegardless`; a window that can become key must not be given the keys there, or Space is no GO and Return answers the question. Only the rename box (a text field) uses `presentForTyping`; with a workspace in Show Mode it too waits for a click, and entering Show Mode closes it.
- With the launcher key behind them, its Return is theirs (`takesReturn`): the chooser opens what is picked, or nothing; under the manager or the delete question it does nothing.
- A name is cut, never its marks (the default, an unusable file): they are a label of their own (`TemplateTile.markLabel`, the launcher row's second label); the tooltip has both whole.
- The save sheet is a sheet on the workspace window, off in Show Mode (entering it cancels the sheet). Save sends `replace: false`; `already_exists` asks, then sends `replace: true`. Names are checked by the engine only.
- Every action is off while the app connection is not connected. A refusal is said in the window it was asked from, never in a modal alert; one for want of an engine goes when it is back (`untilConnected`), and what is wrong with the listing only while it is.
- New copying a default that cannot be read: the engine's `template_unavailable` notice is a Warnings row and a footer notice, which says what opened before it names the template (a narrow footer cuts the end). The row's title says what to do and its detail is the engine's sentence: never the same thing twice.
- The built-in blank template has one name wherever the operator reads it, the lists' (`template.blank`), the engine's `template_unavailable` sentence included.
- After an engine crash an untouched copy of a template comes back from its recovery file (skill `persistence`; `EngineSession.rebind`), and one the engine opened but had not shown yet is reported lost under the template's name (`openedNames`): references/mac-supervision.md of skill `engine-lifecycle`.
- Scenarios: `focus` `template-new`, `template-manage`, `template-save`, `template-rename` and `launcher` take `templates` (names, "Name!" unusable), `default` and `list_tab` ("templates"), drawn with that listing, not the engine's (`mac/scenarios/templates-*.json`).
  - List them by name without regard to case, as the engine does, so a tile's number is the same in the Windows runner, which writes real files.
  - `confirm` `delete_template` and `replace_template` (`name`) draw the two questions; `templates-fallback` opens a new workspace whose default is gone (footer and Warnings row).
