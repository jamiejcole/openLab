# What the app asks of the system while a show runs (`ShowHold.swift`)

- `ShowHold.wanted(for:tick:)` is the one place that decides, from the open workspaces and the Preferences tick (`LaunchPreferences.holdKeysInShowMode`, this Mac's, on until unticked): `keys` while any workspace of this Mac is in Show Mode and the tick is on; `awake` while one is in Show Mode or runs a cue, whatever the tick. A show joined from another computer counts for neither. `AppController.syncShowHold` asks after each change of a store, a window or the tick.
- `keys`: `NSApp.presentationOptions` with process switching, Hide and the Dock (auto-hidden) off. AppKit throws on a combination it does not allow, which would end the app, so only the fixed sets are used, each asked of AppKit once by a unit test (the one with the screen corners needs macOS 27). Force Quit, logging out and the Apple menu are in none.
- AppKit drops the options when a window leaves full screen: `ShowHoldSystem` asks again after each full-screen change.
- `NSApp.hide` works in spite of the options, so the menu's Hide is `AppDelegate.hideApp`, off and refusing while the keys are held: a hidden app takes no GO.
- Whether the options also stop Mission Control's key, its gesture and the screen corners is not measured: the help text does not promise it.
- `awake`: an `NSProcessInfo` activity, user-initiated and latency-critical, but one that allows idle system sleep: sleep is the engine's alone (skill `engine-lifecycle`). The stage host holds its own (skill `video`, `show_on`).
- App tests give `AppController` a recorder in place of `ShowHoldSystem` (nil by default), so no test changes this Mac's keys or Dock; the one that asks AppKit puts the options back in its teardown.
