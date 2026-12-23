# The order of what the operator fires

- GO (key and button), the transport and selection commands, cue hotkeys, playhead moves, Active Cues' buttons, previews and the Network and MIDI cues' Send take a place in the one `PressLine` as they are pressed, with the list, selection and cue states of that moment. Each is sent on a turn of the main queue, so an edit begun before it (typed text, a delete) goes to the engine first.
- Text a press needs taken first is its `after:` closure (Send: the inspector's `commitPendingEdits`): later presses wait behind it, and a refusal drops the press.
- Stops of everything (Esc, Stop All, Hard Stop All, Reset All: `stopsEverything`) never wait: they are sent in the press and call off what still waits (Esc in every workspace, the others in their own). A called-off press gives nil: no beep, a log line. Playhead moves still go, and with one workspace's stop so do hotkeys, ahead of the stop.
- The engine reads each connection on its own, so one press after another on two connections can be handled in either order. The app-scope panic and hotkeys therefore go on a workspace's connection (`EngineSession.pressClient`): one whose last press is unanswered, else the front workspace's, else the app's own; never that of a show on another computer, where a panic stops that show alone.
- A panic whose connection ends before its answer is sent once more on the app's connection: a second panic at worst cuts the fade short.
- Not covered: two workspaces each with an unanswered press at the time of an Esc; the panic follows only one of them.
- The cues that start as a workspace opens or closes are no presses and stay on `store.transport`.
