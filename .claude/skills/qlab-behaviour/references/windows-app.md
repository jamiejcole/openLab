# Windows app: where it differs from the Mac app

QLab has no Windows version, so each row says what the Mac app's behaviour becomes there. Searched for all: the rows of `mac-ui.md`.

Q1310 | Ctrl stands for Command in menus, keys and stored hotkeys, so a show's `command` hotkey is Ctrl on Windows; a hotkey with the Mac's own Control key cannot be pressed there and fires only on a Mac | assumed 2026-12-17
Q1311 | Files dropped on the window go where a new cue would: after the selected cue, or at the end of the list with none selected (not at the row under the pointer, which the system does not report while files are dragged) | assumed 2026-12-17
Q1312 | File > Close of the last workspace shows the launcher; closing the last window by its title bar ends the app, as Windows apps do. Both ask first while cues play and about unsaved changes | assumed 2026-12-17
Q1313 | Redo is Ctrl-Shift-Z, as on the Mac, and Ctrl-Y, as Windows apps have it | assumed 2026-12-17
Q1314 | The continue cell opens a menu of the three modes at a click, on both apps; the C key steps through them | the Mac app's cell, 2026-12-23
Q1315 | A workspace file opened from Explorer while the app runs opens in the running app, which comes to the front; a second app never runs beside it | assumed 2026-12-17
Q1399 | Workspace Settings is one window with a list of its pages under category headings (no second row of tabs), Export and Import under the list, and closing it with its X; the patch and stage editors open over it and close with it | assumed 2026-12-17 (searched: settings window pages tabs done; shots settings.*)
Q1400 | The Mac's File and Window items for Find Missing Files, Copy Media, Pre-Show Check (Ctrl+Shift+W, as Q31) and Output Overrides sit in a Tools menu; Preferences sits in File, as Windows apps put it | assumed 2026-12-17 (searched: preferences menu, find missing files menu)
Q1401 | A region with no warp shows its four corners at the region's edges; typing a corner's place warps it, and Flatten takes the warp off; there is no separate switch to turn a warp on | assumed 2026-12-17 (searched: warp region corner mesh)
Q1402 | Copy Media in a workspace never saved opens its window with the engine's reason and copies nothing | assumed 2026-12-17 (searched: copy media show folder unsaved)
Q1870 | In the Time & Loops picture the wheel with Ctrl (or a pinch) zooms about the pointer and the wheel alone pans, as Windows editors do; Shift-I and Shift-O set the start and end at the insertion point and M adds a slice there, while the picture has focus | assumed 2026-12-17
Q1871 | Before a cue's file length is known (no file, or not yet read) a typed start is kept to before the end trim only; a start past the file's end then shows as the cue's problem, as any start beyond a replaced file does | assumed 2026-12-17
Q1920 | F7 has no command in either app: it is only a hotkey a cue, a list or a cart may be given, and it starts it from the workspace window and a list window, in Edit and Show Mode, as on the Mac | assumed 2026-12-24 (the Mac's code: `TransportKeys.swift` names, no menu item has it)
Q1925 | Windows app: a patch, destination, stage or route row is not dragged out of the settings window as a file, nor one dropped in, as the Mac's grip does: the window toolkit starts no drag to another program. Import and Export move whole tables between workspaces. | assumed
Q2084 | Windows app: Alt stands for Option in a drag that copies cues. Ctrl, usual on Windows, is not taken: a Ctrl press on a row adds it to the selection or takes it out | assumed
