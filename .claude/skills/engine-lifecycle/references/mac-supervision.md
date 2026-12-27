# macOS app: engine supervision

Files: `mac/openLab/Engine/EngineSupervisor.swift`, `EngineProcesses.swift`, `EngineSession.swift`, `mac/openLab/EngineAlarm.swift` (alarm window; outside `Engine/`), `EngineLaunch.swift`, `AutosaveCover.swift`, `mac/openLab/AppLaunch.swift`. The engine side (`engine.json`, `stopping`, relaunch, deadlines) is in SKILL.md.

## Must not break

- **Never signal an engine this app run has talked to.** A dropped connection is retried with backoff for as long as its pid lives.
- **Never attach to or signal a `stopping: true` engine**; wait for its pid.
- **Never end a live engine this app did not spawn, however it fails to answer**: a socket that opens but sends no `welcome` within 10 s is busy (its control loop may be stalled while the audio thread plays), and a refused, reset or closed one says no more (the engine itself closes connections over its 8 handshake places, which any local program can hold).
- **Quit closes with `discard_changes` only after every prompt is answered**, so a later cancelled prompt never loses edits.
- A reused pid is never signalled: liveness is `kill(pid, 0)` plus the process's executable name (`openlab-engine`).
- The alarm is a standard alert window (`EngineAlarm.swift`, `FloatingAlert`) shown without a modal and never takes the keys: Esc and transport keys keep working mid-show.
- Alarm texts say what happened to playback (stopped, or still playing), what openLab does next and what the operator does, with no process ids, signals or file names; a failed restore, discard or recover from the alarm shows `FailureText` (skill `mac-app`), not the engine's message.

## Launch

- **One copy of the app runs.** A second one with the same bundle id (another download, `open -n`) builds no menu and no engine session, fronts the copy launched first (earliest launch date, then lowest pid) and exits, since its Quit would end the shows the first runs. The unit-test host skips this.
- Fronting waits until the first copy has finished launching. From macOS 14 activation is cooperative: yield (`yieldActivation(to:)`) then request the first's activation (`activate(from:options:)`); on 12 and 13 activate it ignoring other apps.
- No `engine.json`, an unreadable one, or one whose pid is not a live `openlab-engine` starts the engine: `posix_spawn`, own process group, stdin and stdout on `/dev/null`, stderr appended to `engine-stderr.log` beside `engine.json`, with `--relaunch-app <bundle id> --collaboration <this Mac's name>` (`shippingArguments`). A stale file also marks the autosaves for offering. A live engine that answers is attached.
- stderr is a file, not a pipe, because the engine outlives the app and a pipe with no reader fails its writes. Emptied at an engine start when over 1 MiB. The app logs new lines to its engine log from a utility queue (reads at most 64 KiB, cuts lines at 2000 characters, at most 200 lines per start). If the app cannot open the file (read-only, a directory, gone), the engine gets `/dev/null` and still starts.

## Start deadline

An engine this app spawned that stays alive but writes no `engine.json` within 90 s (a cold start on a slow machine takes tens of seconds; never to an engine this run reached):
- Raises the alarm "did not start in time" (taken down when an engine answers), gets SIGTERM (SIGKILL after 25 s) on that pid only, and is replaced within the 3-starts-a-minute limit (past it the crash-loop alarm stays).
- Each consecutive engine that misses the deadline doubles the next one's (90, 180, 360 s, capped at 1024 times the first); a connection resets it, so a start of any finite length eventually runs.

A spawned engine that writes the file but fails 3 connection attempts in a row (refused, reset, no `welcome`, or an error before it) raises the "not responding" alarm, with its own message saying a new engine has not answered and will be ended and replaced; taken down when an engine answers. A valid start listens before writing the file, so this means a dead listener or about 30 s of no `welcome`.
This holds at launch and for a replacement after a crash. Nothing plays on it, so if it has not answered one start deadline after its file was first seen, it is ended and replaced as above. Each consecutive engine missing the deadline doubles the next one's (90, 180, 360 s, capped at 1024 times the first); a connection resets it, so a start of any finite length eventually runs.

## Stopping and unresponsive engines

- `stopping: true`: no connection opened, no signal. The app polls for the pid to exit (up to 25 s, just past the engine's 24 s `EXIT_DEADLINE`), then starts a new engine with no alarm. Still alive after that: reported once ("still shutting down", taken down when an engine answers) and waited for.
- After such a wait the new engine's autosaves are always offered (none: nothing shown): the stopped engine may have been forced out before its final recovery writes finished, and a forced exit removes `engine.json` like a clean one.
- An engine this app was connected to that leaves a `stopping: true` file behind (killed, or removal blocked on a hung disk) is alarmed as a stop, not a crash.
- An engine this app did not spawn whose pid lives: after 3 attempts in a row with no `welcome` (refused, reset, closed, or no answer in time) while no connection has been made in this app run, the alarm says the engine is not responding (logged), and the app keeps retrying without signalling it or starting another; the alarm comes down when it answers. An engine that answers with an error is talking and is not counted.

## Running, crash and reattach

- Once a talked-to engine's pid is gone, every window stops showing that run's cues as live (running, paused and waiting states, progress and countdowns cleared: those cues stopped with it). The alarm goes up as a crash when `engine.json` was left behind, else as a stop, and a new engine starts (at most 3 a minute, then an alarm). The alarm is a floating panel above every window with a critical Dock bounce, not modal, never key by itself.
- **Reattach:** when the app connection reaches another run (another token), every window's store is detached and rebound one at a time.
  - A window with a path is reopened with `open`. On `recovery_offer`: `restore` if the window had unsaved changes, else `ignore`. On `already_open` (a reopen cut short): the doc that has it, counted restored when that doc has unsaved changes, and for a window that had unsaved changes as edits lost when it is clean.
  - A window with unsaved changes and no autosave newer than its file is reopened from the file; the alarm and its log say its edits are lost.
  - An untitled window uses `open_recovery` of its workspace id's autosave. The engine writes one for an untouched copy of a template too, so a clean window comes back whole and is reported as reopened, not as restored.
  - A clean untitled window with no autosave is asked for as a blank workspace (`new_from_template` with no name), never as `new`, which copies the default template; but only if the `workspaces` list said it was not a copy (`from_template` false). A copy is lost and reported so. One neither listed nor shown yet when its engine went cannot be matched to an autosave: it is reported by the name it was asked for as (`EngineSession.openedNames`), pointing at File > Recover Autosaves.
  - Each list stands where it stood, and GO is on the same list (Q1993): `open` and `open_recovery` carry it (`standby`), and the engine has it as it installs the doc, so a GO from anywhere, however early, fires the cue that stood by and not the top of the show. No move is sent afterwards: it would come behind a console's GO.
  - `standby` also says when the engine that is gone was last heard from about that workspace (`last_heard_ms`; `WorkspaceStore.engineClient(_:didReceive:)`, not the app's own log lines; Windows `Doc::receive`): the new engine lists the times of day that came since in Warnings and starts none (Q2009).
  - It is kept until the window's connection to a new engine is up (`WorkspaceStore.standbyBefore`; Windows: `Doc::restore_standby`), over any number of engines gone meanwhile. A cue lost with its edits leaves its list at its first cue, the active list the active one. Then Show Mode is sent. Overrides and always audition stay off. A blank workspace (`new_from_template`) has nothing to stand on.
  - A list with no cues is left out of `standby`: it is not past its last cue, so if its cues are back in the file (their removal was lost) it stands at the first.
  - A window that cannot be rebound closes and is listed in the alarm. The Windows app (`reattach.rs`) does the same.
  - A bound connection is pinned to its run's token and never says `hello` with an old doc id to a new run.
- An unclean end (the previous run's marker) raises no alert of its own: it is a show-log and Warnings record. Only autosaves no window holds raise one, a standard alert about recovering unsaved changes (Restore Autosaves… / Not Now); with none, nothing is shown.
- Then `scan_recovery` entries no open window holds are offered behind the alarm's Restore button (one prompt each, at most 8 workspaces). The same offer is in File > Recover Autosaves... whenever the engine is connected, so a dismissed or never-made offer (a quit during reattach, an untitled workspace) stays reachable.
- A File > New or Open during the reattach gets its window at once, unless a waiting window will claim the path just opened (the engine answers `opened` before it lists the doc, so the decision uses the requested path). For the same reason a `workspaces` list that omits a doc closes its window only if an earlier list of that engine run named the doc.

### Which autosaves are offered (`AutosaveCover.swift`)

- A current autosave of an open workspace belongs to its window and is not offered: matched by workspace id and the `path_hash` of `workspaces` (another copy of the show, same id at another path, is offered). A window known to be untitled holds only its hashless autosave. Where the hash is unknown (an engine without the field, a Save As not yet in the list) the workspace id alone decides.
- An autosave set aside as stale (`stale: true`) is offered even when its workspace is open, since it may hold the newest work (file times are unreliable), and its prompt says it was set aside. That prompt has Restore, Skip (offered again next time) and Delete…; Delete asks for confirmation (it cannot be undone), then sends `discard_recovery` and drops the entry from the alarm's offer. 
  Exception: one that was itself loaded into a window in this run (via `open_recovery`, matched by workspace id, path hash and time; or `open` + `restore`, matched by the offer's time and the window's workspace id). A time alone never hides one: a window saved after a set-aside autosave never held its edits.
- When the alarm offers a set-aside autosave of a workspace the reattach reopened from its file with edits lost, the line says an earlier autosave was set aside and can be restored (matched by workspace id). The window's own log line does not claim the edits are gone for good.

## Quit

1. The prompts. 2. `close { doc, discard_changes: true }` for each workspace answered Don't Save, only once no later prompt cancelled the quit (the shutdown would otherwise write a recovery file for it); a failed or stalled close is logged and the quit goes on. 3. `goodbye { shutdown: true }`. The engine leaving after it is no alarm.
- `EngineClient.goodbye` waits (at most `goodbyeWait`, 2 s) for the engine to close the connection before the app closes it: a connection the app closes under arriving answers is reset, and the reset can discard the unread goodbye (the engine then played on as after a crash).
- An engine this run started that no connection has reached yet (a quit while it comes up, or Quit Anyway while a new one starts after a crash) gets SIGTERM and no "not responding" prompt: left alone it would run on with the audio device open, since only a dropped app connection makes it relaunch the app.
- No engine is started once the quit is decided. An engine this run talked to, or one it did not start, is never signalled.

## Test engine

The app's tests run the real engine as the Debug-only test engine (`-OpenLabEngine test`, `EngineLaunch.swift`): on the virtual device (skill `devices`), with an Application Support folder of its own, ending with the app (`--watch-stdin`), never relaunching it. Tests: `mac/openLabTests/EngineLifecycleTests.swift`, `EngineSessionTests.swift`, `openLabUITests/EngineAlarmUITests.swift`.

## Warnings page of the status window (app half; the engine's `preshow_check` is not used by the app)

- Window > Workspace Status (Shift-Cmd-W) and View > Warnings (Cmd-B) open the workspace status window on its Warnings page (`WarningsPageController.swift`; its own window is never shown); the status window never takes the keys from the workspace window.
- The list is live: the workspace window hands it `WarningRows` whenever the footer's count is recomputed. Choosing a row makes its workspace window key and selects its cue without moving the playhead; in Edit Mode it shows the inspector (Basics tab for file and target problems).
- A lost or failed audio device is the footer alarm and a row here; both clear when it is back.
  - The footer alarm is always whole (`fitCentre`, Windows' `footer::fitted`): count, notice, GO's list, audition's words, a guest's rights, then the override words give way, which keep a piece; `inputOffMark` never does; last, the lost device's name is cut in its middle. The override words' and the mark's tooltips name every override on.
- Tests: `WarningsPageTests`, `StatusWindowTests`, `FooterWarningsTests`, `WarningsPageUITests`.
