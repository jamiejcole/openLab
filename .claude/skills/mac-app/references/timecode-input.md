# Timecode input in the app (TRG-04)

- Files: `TimecodeInput.swift` (`TimecodeSyncSettings`: a list's `timecode` object as the engine has it; `TimecodeTriggerSpec`: a cue's `triggers.timecode`; `TimecodeInputText`; `TimecodeInputOrder`), `CueListTimecodePane.swift` (the cue list inspector's Timecode tab), `InspectorTimecodeTrigger.swift` (the Triggers-tab row and Capture), `TimecodeStatusWindow.swift` and `AppController+TimecodeStatus.swift` (the app-wide window and its monitor).
- State: `WorkspaceStore.timecodeInputs` holds each list's last `timecode_input` change (off removes it).
  - The engine sends each followed list's status again after every snapshot (a connection made later, a reconnect, a resync), so a snapshot keeps the status of a list that still follows until that arrives and drops the rest: a list whose sync went off while the connection was away gets no off.
  - An engine run that ends (`clearRuntime`) drops every status: no list reads in sync with an engine that is gone. `timecodeRunSince` orders the streams by when each began running, across every workspace, so the monitor shows the newest. A change of problem counts as a notice, so the Warnings list refreshes.

## The list's Timecode tab
- Tab id `list-timecode`, beside Basics and Triggers: the sync box and its note, source kind (MTC, LTC) and source, SMPTE format, a Status button (opens the Timecode Status window), the state line, on-start and on-stop menus, lookback seconds (only for that choice; 0 to 86400) and freewheel seconds (0 to 2).
- MTC offers the MIDI inputs, LTC the input patches with a channel menu (the patch device's inputs, 64 while not known; the list's channel always offered). None chosen reads as not following.
- A source not here stays chosen: a missing MIDI input reads "Name (not connected)" (its bare name before the engine has listed the inputs); a removed patch reads as gone.
- The state line: not in sync, no source, in sync with the code, freewheeling with the time left, or the problem. A yellow line under it when the stream's format is not the list's; hidden, its line takes no room.
- Each change sends the whole object (`set_cue_list_timecode`), built on the last one sent and not yet answered (`timecodeSent`), not on the model, which the tab redraws up to ten times a second; a refused number restores the field and the inspector's message line says why, until the next change.
  - A problem on the state line and the format warning are in the caution colour of the Warnings rows. The LTC channel menu is 104 pt wide whatever it lists. Show Mode disables every control but Status; the state line keeps running.
- The tab asks for the input and MIDI device lists once; the engine sends changes after that.

## The timecode trigger
- On the Triggers tab after the time-of-day row: box, time field, Frames / Real time, Capture; it wraps as the other rows at a narrow width. Show Mode locks it.
- A time is typed as the other time fields read it (digits from the right in pairs, or with separators; in real time a decimal point is the seconds', `1:00:00.5` half a second, rounded to a hundredth).
  - Changing Frames / Real time redraws the field at once, also while it is focused, unless something was typed in it. Frames must be below the list's frame rate (hundredths in real time); a refused time restores the field and says why. Shown in the list's format (`;` before drop-frame frames). Changing Frames / Real time keeps the moment.
- Capture: each shown cue takes its list's current frame (running or freewheeling), box ticked, as one transaction. With the list not following, or no code arriving, nothing changes and the message line names the list.
- Warnings: while a list reports a problem, each of its cues (children included) with the trigger on gets a row naming the list and the problem, opening the Triggers tab.

## The Timecode Status window
- Window menu, Shift-Cmd-E; identifier `timecode-status`. A non-key resizable panel with a Float box in the title bar (floating level). It is synced only while it or its monitor shows (or a scenario draws it).
- The last column of each table takes the width the others leave, so it ends at the window's edge. Incoming: one row per list with sync on or a status, across every open workspace: mark, "list – workspace" (a long list name is cut before the workspace) over "MTC – device" or "LTC – patch, channel N", code over state (a problem or format warning in the caution colour). Outgoing: each running Timecode cue with the code it sends, worked out from its start and elapsed time.
- The mark: running a green dot; freewheel a pie of the time left coloured by the on-stop choice (red stop, yellow pause, grey nothing); waiting a grey ring; a problem a yellow ring. Show opens a resizable black monitor of the newest stream.

## Scenarios and tests
- `mtc` plays MIDI timecode from an open virtual input (`TestEngine.playMtc`: a full frame, then quarter frames, device time moving a frame per four); `focus` `timecode-status` draws the window off screen. Scenarios `timecode-list-tab`, `timecode-trigger`, `timecode-status-window`.
- `TimecodeInputSpecTests` (logic) and the flow tests in `TimecodeCueTests.swift` (`extension MidiTests`, real engine). LTC: `TestEngine.request(.inputLtc(name:channel:code:))` (Debug only, `InputLtcCode`) puts code on a virtual input's channel from a start frame, running on with device time; nil puts the steady level back, which carries no code and so reads as unreadable after half a second. `verify-bundle.sh` refuses a Release app holding `input_ltc`.
