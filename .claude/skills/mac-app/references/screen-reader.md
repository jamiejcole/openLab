# VoiceOver (UI-05)

What is said is the same in both apps (rows Q2015-Q2020 in skill `qlab-behaviour`); the Windows side is skill `windows-app`, its screen-reader reference. Files: `Spoken.swift` (`SpokenCue`, `spokenRow`, `SpokenNotices`), strings `spoken.*`.

- A row's words are `CueRowView.accessibilityLabel`, a tile's `CartTileView.accessibilityLabel`: both call `CueListViewController.spokenRow` when VoiceOver asks and never before, so a runtime change works out no words. Never set them as a stored label.
- Order: number and name, state and marks (joined by commas), a semicolon, then why it is broken, type, target, times that are not zero, continue mode, level in groups. Never a running time: the words would never be the same.
- Whether a row is selected and a group is open is AppKit's outline's own to say; the row's words do not repeat it. "Standing by" is the playhead, apart from the selection.
- The cells keep their own labels (the status images' are what tests read).
- The GO button is named with the cue it fires (`MastheadView.nameGo`), also while the standby line still shows the cue whose notes are being typed. Pressed by VoiceOver it is the button's own click, so the engine's double-GO protection holds. Stop All has no button in either app: its key only.
- `SpokenNotices` (one for each workspace window) tells a cue that breaks, Show Mode on and off; `EngineAlarmController` tells the engine lost and back. Each once, by `announcementRequested`, only while VoiceOver runs (`isListening`).
  - Cues that break within `gather` seconds of a notice are one notice; one mended by then is none. What a playing cue does is never told.
- AppKit keeps the mouse from a window under a sheet or behind a modal one, but not a reader's press: `NSView.isUnderQuestion` is asked by GO, Pause, Resume and Reset All, the cue toolbar, New List, New Cart, the footer's mode switch, a row's and a tile's choice, a tile's start and every `accessibilityPerformPress`. Panic All works whatever is up.
- Tests: `ScreenReaderTests` (CueListTests.swift), `testFireATileByClick`, `testEngineCrashAlarmsStartsANewEngineReattachesAndOffersRecovery`. They set `SpokenNotices.isListening` and `announce` and put them back.
