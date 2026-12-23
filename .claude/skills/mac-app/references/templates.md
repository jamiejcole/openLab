# Workspace templates (WS-05) in the Mac app

The engine lists, saves, renames, deletes and reads templates (docs/protocol.md "Workspace templates"); the app never reads the Templates folder. Code: `TemplateCenter.swift` (listing, requests, which window is up), `TemplateWindows.swift`.

- File: New From Template (Shift-Command-N), Save As Template, Workspace Templates (New Workspace From, filled when it opens; Manage Templates). The settings' Templates category has a Workspace Templates page whose button opens Manage Templates. Launcher: Recent Workspaces and Templates tabs, Manage, and a bottom button.
- New From Template and Manage Templates have no text field: they are floating `NonKeyPanel`s, so the workspace keeps GO, Space and Esc. Never make them able to become key. Rename has a text field and takes keys. Delete asks with a `FloatingAlert`.
- Save As Template is a sheet on the workspace window, off in Show Mode (entering it cancels the sheet). Save sends `replace: false`; `already_exists` asks, then sends `replace: true`. Names are checked by the engine only.
- Every action is off while the app connection is not connected. A refusal is said in the window it was asked from, never in a modal alert.
- New copying a default that cannot be read: the engine's `template_unavailable` notice is a Warnings row and a footer notice naming the template.
- Scenarios: `focus` `template-new`, `template-manage`, `template-save`, `template-rename` and `launcher` take `templates` (names, "Name!" unusable), `default` and `list_tab` ("templates"), drawn with that listing, not the engine's (`mac/scenarios/templates-*.json`).
