# The order of what the operator fires

This is the one description of the rule for both apps. It uses the Mac's names; what differs on Windows is at the end.

- GO (key and button, from a list, inspector or effect window too), the transport and selection commands, the hotkeys of cues, lists and carts, playhead moves, Active Cues' buttons, previews, the audition keys and the Network and MIDI cues' Send take a place in the one `PressLine` as they are pressed, with the list, selection and cue states of that moment. Each is sent on a turn of the main queue, so an edit begun before it (typed text, a delete) goes to the engine first.
- Text a press needs taken first is its `after:` closure (Send: the inspector's `commitPendingEdits`): later presses wait behind it, and a refusal drops the press.
- Stops of everything (Esc, Stop All, Hard Stop All, Reset All: `stopsEverything`) never wait: they are sent in the press and call off what still waits (Esc in every workspace, the others in their own). A called-off press gives nil: no beep, a log line. Playhead moves still go, and with one workspace's stop so do hotkeys, ahead of the stop.
- The engine reads each connection on its own and stops reading one with 64 messages unanswered, so what goes on a workspace's connection waits behind the edits of a drag, and presses on two connections can be handled in either order.
  - Every app-wide panic (Esc, the button, the command; `EngineSession.panicAll`) goes in the press on the app's own connection, whatever waits elsewhere; only with that one down, or ended before the answer, on a workspace's.
  - So the engine can carry out an Esc before a start (`TransportAction.starts`, a hotkey) sent ahead of it, which would then play on. **Only the engine's numbers tell**: the answers to a panic, a hotkey and a transport action name the `seq` each workspace had reached (docs/protocol.md, Transport actions). When an answer comes, or whether it has come, says nothing.
  - The one rule (`PressOrder`): a start pressed before an Esc whose `seq` is not below the Esc's was carried out after it, and its workspace gets a `transport` `panic` again, once for each such Esc (so two still cut at once). Compared per workspace, as soon as both answers are in, one past its deadline too. Never on a guess: a second panic during the fade stops everything hard. With an alert up (`isModalUp`) no answer is seen, so it goes in the press, behind every unanswered start.
  - What is pressed after an Esc waits until that is settled (`PressLine.isHeld`): the Esc, every start before it and every panic sent again are answered, overdue or lost with their connection. Read first, it would be stopped by one of them.
  - A cue hotkey goes on a workspace's connection (`pressClient`): one whose last press is unanswered, else the front workspace's, else the app's own; never that of a show on another computer.
- A show on another computer has a `PressLine` of its own: a slow link, or an Esc our engine has not settled, holds up only the presses of the show it concerns.
  - Esc in one of its windows, or in a sheet or popover on one (`panicNow(and:)`, `remoteInFront`, `NSWindow.withHosts`), sends that show's `transport` `panic` and ours in the same press, each calling off its own line; Esc in a window of ours calls off nothing pressed there.
  - What is known to be refused there takes no place in the line (`controlRefusal`, asked at the press).
- `press` counts its messages for the GO list (`beginTransport`) at the press, not at its turn: a list the operator goes to while one waits is the later choice (references/list-triggers.md). `go` reads the list (`goTarget`) at the press too, and both it and `perform` whether always audition is on: switched while a press waits, it changes only the presses after.
- A template's effect window and the settings window fire nothing but Esc and cue hotkeys, which are sent like any other.
- Save leaves the caret in the box typed in, in the inspector and in an effect's window (`NSWindow.commitTypingInPlace`): with it gone the next Space would be GO.
- Stop All, Hard Stop All and Reset All go on their workspace's connection and wait behind its unanswered edits: the engine takes them on no other (an app connection's only transport is the panic).
- The cues that start as a workspace opens or closes are no presses and stay on `store.transport`.

## On Windows (`engine/crates/app/src/press.rs`)
- `Client::transport`, `transport_all`, `hotkey` and `panic` are the only ways to fire or stop. A press is sent in the call, on its workspace's connection, behind the edits sent before it, so there is no turn to wait for: the line (`Presses::waiting`) holds only what is pressed after an Esc that is not settled.
- `Order` is the Mac's `PressOrder`. Esc (`Client::panic`) goes on the app's connection, else on a workspace's; `press_answered` takes every answer in, `stop_again` sends the panic again, and `advance_panics` then what waited, in order.
- Stop All, Hard Stop All and Reset All go behind the starts on their workspace's connection, and call off what waits there. A hotkey goes on a workspace's connection (`press_conn`), as on the Mac.
- A show on another computer waits for nothing: its presses, its panic too, go on its one connection as they are made.
- A press called off answers its `Call` with `Failure::CalledOff`: a log line, nothing in the footer.
- `transport_quiet` is for the cues that start as a workspace opens or closes.
- Each press says until when it is waited for (`EngineClient.timing`, `SteadyClock`; `docs/protocol.md`, `timing`): its deadline, or sooner when the connection would be closed before that, less 50 ms as timers are not exact. After that the engine does not start it. So no path may tell the operator that a press failed before that time while the engine can still read it.
