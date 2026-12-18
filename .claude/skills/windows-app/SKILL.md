---
name: windows-app
description: "Load when changing or reviewing the Windows app (engine/crates/app): session, client, store, supervisor, windows, cue list, inspector, settings, keys, alarm, tests, self-check, or the Windows packages (windows/). The macOS app is skill mac-app; the messages are skill wire-protocol."
---
# Windows app structure

Must not break: GO and Esc never depend on what has the focus; nothing the app draws or is sent can panic it; Show Mode opens no dialog by itself and sends no edit; the engine plays on when the app goes away.

## Stack
- Rust, egui/eframe, one crate: `engine/crates/app` (package `openlab-app`, a library and the program). It ships on Windows only; it builds and runs on macOS so that its tests run there.
- Drawn with wgpu: DirectX 12 on Windows, which falls back to the software adapter (WARP) on a machine or runner without a usable graphics chip.
- The wire types are `openlab-core`'s own (`protocol`, the model). The workspace lints apply: no `unwrap`, `expect`, `panic!` or indexing outside tests.
- Fonts are the system's (`ui/theme.rs`: Segoe UI and Segoe UI Symbol; the system font on macOS). None is shipped, so egui's own are off; on macOS the system font is drawn at its text optical size (17), as AppKit draws it. `theme::semibold` and `theme::bold` are AppKit's heavier weights: Segoe UI Semibold and Bold on Windows, the macOS system font's weight axis at 590 and 700; a missing face is drawn regular and logged.
- The look follows the macOS app: its palette (AppKit's system colours, `theme::Look`), type scale, controls, layout and sizes; the window's frame and fonts stay Windows'. Text of 20 points and more uses the display cut (`theme::display`), as AppKit's.
- `ui/controls.rs` holds a twin of each AppKit control the macOS app uses, at AppKit's sizes, insets, corners, faces and focus ring for every state.
  - Buttons (push, round-rect, inline, textured, square, small square, help), check and radio, pop-up, segments, tab strip, field, search, stepper, slider, disclosure, colour well, spinner, the Target path box, labels (`label`, 2 points in, label colours `look.label` and `label_dim`), table header cells and columns.
  - egui's own widgets take the same faces until a surface uses these.
- A control draws with `crisp`, which keeps a disabled control's own measured colours instead of egui's fade.
- Icons are the Mac's own SVG drawings, read from `mac/openLab/Assets.xcassets/Icons` and rasterised at the size shown (`ui/svg.rs`, `icons::drawing`); a few still drawn as shapes (`ui/icons.rs`).
- All text is in `strings.rs`, in our own words.
- Behaviour is the macOS app's; Ctrl stands where Command does.

## Layers
- `session.rs`: the sockets, token and reconnect, on a thread of its own; `supervisor.rs` (pure) with `processes.rs` finds, starts, watches and replaces the engine from that thread.
- `client.rs`: one app connection and one per workspace; requests give a `Call` to poll. `reattach.rs` takes workspaces up again after a new engine or a new app.
- `store.rs`: a workspace as the snapshot and changes build it. Pure; a change costs what it touches. `cues.rs`, `rows.rs`, `times.rs` and `ui/transport.rs` are pure rules over it.
- `ui/`: reads the store and pushes `Do`s (`ui/window.rs`); `ui/perform.rs` carries them out after the frame. A view never touches the client.
- Whole values: an edit that sends a whole value (a cue's triggers, duck or fade-and-stop others, the MIDI controls, a region's blend) is held in the window's `ui/sent.rs` `Sent` from when `perform.rs` sends it until the engine answers it in any way (done, refused, timed out, connection lost); the window's held edits go with it.
  Every later edit of that value (a tick, a typed field, a MIDI capture, a recorded hotkey, a paste) starts from the held ones and those in `out`, never from the store alone, or it would undo one the engine has not answered yet: a click that ends typing makes two in one frame, and a slow engine leaves one unanswered across frames.
- The engine does not refuse edits in Show Mode: `Client::edit`, `edit_call`, `undo` and `redo` do (`Failure::ShowMode`). Workspace settings are not locked, as on the Mac, except the two MIDI pages, which Show Mode greys (`ui/settings/mod.rs`).
- The app sleeps until a message, a key or the pointer wakes it, and draws about 30 times a second only while something plays.

## Where things go
- An inspector tab: one file in `ui/inspector/`, a `Tab`, and its place in `tabs()`. A field that is typed in uses `typed()`, which keeps the draft and commits on Enter, Tab or a click elsewhere.
- A settings page: one file in `ui/settings/` and a `Page`; its words in `strings/settings.rs`.
- Everything the settings window and the tool windows hold (drafts, a key or OSC address being captured, the open patch or stage editor, the engine's answers) is in `settings::State` on the window.
- `settings::text` and `number` keep a draft and give the value when typing ends; a number out of range is said at the top and not sent. `ask` puts an answer in the state, `tell` asks again after a change, `set` is a settings edit. Closing the window closes its patch and stage editors.
- The settings window, as the Mac's: categories down the left (General, Controls, Templates, Audio, Video, MIDI, Network), a category of several pages shows them in a bar of segments over the page (`controls::segments_filling`), Import, Export and Done along the foot. Ctrl+, opens it or brings it to the front and never closes it (`State::open_in_front`).
- Pages: General (with the backups folder's button and its size, read on a thread of its own), Keyboard, OSC and MIDI Controls (an address or a message per action, a 4-digit passcode for OSC), Cue Templates (a template's first edit makes it, as one transaction), Audio Outputs, Video Outputs, Output Routing, Output Devices, MIDI Outputs, Network Outputs, OSC Access. Rows that move have a grip (`settings::grip`, `dropped_at`).
- The patch editor (`patch_editor.rs`): name, cue outputs and device over three tabs (cue outputs' names, the routing matrix of `patch_routing.rs`, device outputs), Copy Routing (defaults or another patch, one transaction), Unmute All and Done. A crosspoint is typed after a double click; an empty or minus-only entry takes the pair out of the list, as the Mac's. Faders send on release, since a settings edit is not merged with the one before.
- Video pages (`video.rs`): an add pull-down, a one-line note and a bordered table whose name and display columns share the room as the Mac's (`fit`). A route's display, layout part and guides are set in its row; its size, turn, scaling, warp and rear projection under its row while its Edit is on. A new stage opens in the stage editor, which holds its size, layer, black between cues, regions, blend, mask and warp mesh.
- Export writes the settings file of `docs/file-format.md`; Import is a sheet over the settings window that reads one and applies what was ticked as one undoable transaction.
- Tool windows (Tools menu): Find Missing Files (laid out as the Mac's: what to do, Choose Folder and the folder, a Use / Used by / File found table, a summary line, Close and Relink at the right; a file found more than once says how many in its row with a Choose / Change button;
   after a search a sheet asks which one, a cue after the other (Skip leaves it, Use This File ticks it); the rows are in cue-list order, titled number, two spaces, name; relink as one edit), Output Overrides, About openLab (Help menu);
  File: Preferences (this computer's), New from QLab Workspace (inspect, then a 720 by 460 sheet as the Mac's in two pages: the cues it cannot convert, each Delete (the default) or Placeholder, with Delete All / Leave All as Placeholders, or Continue when the rows differ; then where each output plays, Back and Create Workspace; then import).
  A patch whose device this computer lists by that name (exactly, then ignoring case) and a video output whose display has its name are filled in when the lists arrive, unless chosen already.
  When the new workspace is open a 620 by 420 Conversion Notes sheet tells what was converted, kept as placeholders and deleted, and the notes a row each with a severity mark; Save Notes writes them as text (the sheet stays), Done puts it away (`Kind::QlabNotes`).
  Copy Media into Show Folder starts the copy; its end is a footer notice. There is no pre-show check window (the Mac has none).
- The workspace status window (`ui/status.rs`, `Tool::Status`, "Workspace Status: <name>") has three pages.
  - Warnings (`ui/warnings.rs` rows as the Mac's WarningRows: the words are `strings/problems.rs`; a cue's refusals to start are counted on its row, a load repair its problem already says is left out, a device's notices are one row per device and kind, a warning that repeats is one row with its count; then the workspace's and the running warnings; a row chosen reveals its cue, Inspect Cue too; Hide and Show hidden for as long as the window lives; Find Missing Files on a missing file's row).
  - Logs (`ui/log.rs`: the Cue starts tick is the page's own, the OSC and MIDI ticks are the workspace's log settings; search over every column and the source; the least level shown; Empty Log empties the page only; Refresh reads the engine's tail; times in UTC, std has no time zone).
  - Info (name, id with Copy, file).
  - View > Warnings (Ctrl+B), Workspace Status (Ctrl+Shift+W) and the footer's button open it on Warnings; none closes it.
- The menu bar (`ui/menus.rs`) has the Mac's menus, items, order, separators and on/off rules (File, Edit, Cues, Tools, View, Window, Help), Ctrl for Command. There is no app menu: Preferences is in File above Exit, About ends Help, Ctrl+, opens Settings. Transport has no menu (the Mac has none): its keys only.
- Find (Edit menu, Ctrl+F): a bar in the place of the cue-type row over the shown list (`ui/find.rs`); Ctrl+F opens it, then goes to its field, then closes it; Return and Ctrl+G step on, wrapping; found rows are tinted; Show Mode closes it.
- A tool window (settings, status, the editors, preferences, Find Missing Files, the overrides): `ui/tool_window.rs`, a window of its own (an egui viewport drawn in the same pass as its workspace window), at the macOS app's size and least (`Tool::spec`), centred over its workspace window a quarter of the spare height down the first time (as AppKit's `center`) and where it was left after that (`Frames`, per workspace window).
  - It has the keys while in front: GO and the hotkeys do nothing there, Esc panics, Ctrl+W closes it. Its state (page, drafts) lives on the workspace window, so a window closed and opened again shows what it showed.
- Where the system gives no windows of their own (the test harness) the same window is drawn inside the workspace window, kept off the GO area.
- A question: a `Kind` in `ui/questions.rs`, its answer in `ui/perform.rs`. Questions are for what the operator asked for; what happens by itself is said in the footer or the alarm band.
- A question is a sheet hung under the window's menu bar, as the Mac's: the yes/no ones (a problem, quit or close while playing, unsaved changes, recovery, delete list) are AppKit alerts, 260 wide: the app's icon, a bold title, the words, then the buttons, side by side with the default at the right when there are two, else stacked with the default on top.
  The first button is the default and Return answers it; quit and close while playing put Cancel first, so a stray Return keeps the show going. Esc is Cancel where there is one (and panics, as everywhere).
- The cue number sheet (Ctrl-J) is the Mac's: a close button in its corner, the words and a 170-point field, one default button of the same width under it at the right; no title drawn. It grows to fit its words.
- A command: an `Action` in `ui/actions.rs` with its name in `strings.rs`, its key in `CHORDS`, and `is_edit` if Show Mode locks it.
- New cue keys: Ctrl+0, 1, 3, 5, 7, 8 and 9 add the first seven types in the toolbox's order, by place, as Cmd and that digit do on the Mac (`actions::DIGITS`); 2, 4 and 6 add nothing, and the types after the seventh have no key.

## MIDI
- The store keeps the engine's device list (`midi_devices`, asked once per window by `ui/midi.rs`; the engine also pushes changes) and the last captured message. A Capture (a trigger's, or a controls row's) is one `Window.midi_wait`; `ui/midi.rs` arms it, takes the message, and ends it when its place leaves the screen (another cue selected, the page closed, the Triggers tab left), on Esc and in Show Mode.
- The MIDI cue's tab is Settings (`inspector/midi.rs`): patch, message type, then voice, MSC or SysEx fields. The patch pop-up lists No patch, the workspace's patches, then Edit MIDI Patches (the settings' MIDI outputs page) and Add Patch for Device (a submenu of the outputs no patch uses; the new patch is chosen for the cues in one undo step). The cue's problem is shown under the patch line in red.
- Numbers out of range and MSC text are refused in words and the old value kept; SysEx text is accepted as typed. Send Now previews the cue. A MIDI trigger is one row on the Triggers tab; a captured message sets command, channel and both bytes as one edit.
- Output Overrides has six MIDI switches; a held-back cue (network, timecode or MIDI) has a red dot and ", output switched off" in its row label, and the footer says an override is on.
- The Log window carries the two MIDI log ticks.

## Inspector
- `tabs()` in `ui/inspector/mod.rs` lists each kind's tabs in the Mac's order; a tab whose cue makes no sound (a Text cue, a Video cue with a silent movie or no file, a Fade aimed at either) has no Levels or Trim. Tabs that fill the pane (`Tab::fills`: Levels, Trim, Curve, Timing & Loops, Geometry, Text) lay out their own columns, which keep their width and scroll when the pane is short; the rest scroll as one form.
- Each tab is laid out as the macOS app's, its sizes named as constants in its file (Basics' columns, the Geometry tabs' 185 / 300 columns run to the tab's edges, the Levels side column 170 wide); labels are the small secondary words, before or over their controls as on the Mac.
- The inspector pops out (the button at the right of the tab strip) into its own window, `Tool::Inspector`, and back; while it is out `window::show` draws no docked panel and the list takes the room. It is the same inspector, on the same selection.
- Several selected cues: a tab shows a value only where they all agree and an edit goes to each as one undo step (`change`, `set`, `cues::all`). A field that is off for them (Number, a Duration not typed) is empty rather than mixed; their files show in one plain box that says Mixed, without the clear and choose buttons. Tabs that read one cue's file or picture (Trim, Timing & Loops of mixed kinds) are left out.
- Levels (`levels.rs`, `matrix.rs`): faders stand over their boxes at the board's foot, the gang letter and colour under each box, then the inputs and crosspoints rows; a mixed level reads a dash.
- The Levels side column has Set Default Levels, Set All Silent, Gangs, Clear Mutes and Edit Patch (the cue's patch in the settings); a Fade's has Set Levels from Target, Set All Silent and Set Gangs, the chosen level's Fade tick, and at its foot the stop tick, the fade mode and Preview.
- In Timing & Loops the chosen fade point is drawn larger and Delete removes it.
- A value the engine refuses is said in the footer and the field goes back to the stored value; the app checks only what it needs to draw (`slices.rs`, `geometry.rs`), and the engine stays the judge.
- The Levels and Trim tabs of an Audio cue meter each output: a bar just right of its fader (`matrix::Board::meters`), hidden in gang mode and absent from a Fade's tab. The bar holds the engine's peak for the cue and falls 20 dB a second (red from -3 dB, yellow from -12, as the Mac) on the app's own clock (`levels::held_meters`), so a cue the engine has stopped reporting runs down; each bar is a `ProgressIndicator` named `Meter, output N` whose value is its fill.
- Shared drawing is a widget under `ui/`: `matrix.rs` (levels), `curve.rs` (a fade's shape), `waveform.rs` (trims, slices with their play counts, built-in fades; it asks the engine for peaks at its own width).
- The Geometry preview draws the picture's corners from `openlab_core::video_geometry::quad`, so it matches what the stage host shows; a drag moves the picture and is one edit on release.
- Playback rate (AUD-13): Timing & Loops of an Audio or Video cue has a Rate field and a Keep pitch box (`slices.rs` `Change::Rate`, `KeepPitch`; `parse_rate` holds 0.03 to 33 and refuses 0, negatives and non-numbers). A Video cue on a still has them disabled.
- A Fade aimed at an Audio or Video cue, or at none, has an Audio FX tab (`inspector/fade_rate.rs`) with the rate fade box and its target rate.
- The list's duration is the engine's rate-scaled length; a looping cue's pass time divides by the rate its progress shows (`Store::play_rate`). Rate and Keep pitch are Paste Properties items. The Mac's drag up and down on the Rate field is not built here.
- Select Cue (Ctrl+J) has the Mac's playhead row (`or` and Use the Playhead's Cue, Ctrl+P) and Move Playhead to Cue (Ctrl+Shift+J) is the same sheet with one button. Paste Properties (Ctrl-Shift-V) asks which of the copied cue's properties go onto the selected cues (`paste.rs`: what each kind takes, as the Mac's sheet), then sends one transaction.
  The sheet is the Mac's, 700 by 440: the title, one bordered list in which each category is a tick of its own (on, off or mixed; a click ticks or clears all its properties) over its properties,
  A right column with the hint, the eight quick sets with their keys (a, c, p, 1 to 5) and an Open with pop-up at its foot (kept in this computer's preferences, with the set last pasted for the p set), Up, Down and Space move and tick the highlighted row (`Question::takes_keys` keeps Space from being GO), Cancel at the left and Paste (the default, always on) at the right. Levels go across as they are, not fitted to the other cue's outputs.

## Keys
- `ui/keys.rs` takes key events before any widget sees them: Esc (panic) always; then, unless it types in a field, the workspace's key map, the list's keys, menu commands, and cue hotkeys.
- While a hotkey or a key-map key is being captured, the next key is that, not a command; Esc is still panic and ends the capture. A key another action has is refused by the engine and said.
- A held key is one GO. With the setting on, GO waits for the key to come up.
- A held cue hotkey (`keys::Held`, app-wide like the hotkeys) is let go when its key comes up in any workspace window, and at once in a frame where no workspace window has the keys; a window behind another never lets it go.

## Main window
- Its parts are the Mac's, top to bottom: the menu bar (exactly `MENU_BAR`, its line included), the GO area (`ui/masthead.rs`, sized by `masthead::Metrics` from the window as the Mac's MastheadMetrics), the cue toolbar or the Find bar in the same 36-point row (`window::BAR_HEIGHT`), the list, and the footer (`ui/footer.rs`, 36 points). The toolbox (`ui/toolbox.rs`, 164 wide) is at the list's left; the sidebar at the right beside the GO area and list; the inspector under both.
- The footer: Edit/Show segments, the toolbox and GO-area toggles at the left; the count, then a device alarm or an override note, then the newest notice in the middle; the settings gear, sidebar and inspector toggles and the warnings mark at the right. Show Mode greys and turns off the toolbox and inspector toggles. A copy into the show folder that was asked for, failed or was cancelled ends with a line there for a minute (`footer::copy_notice`).
- Hiding the GO area hides the cue toolbar with it (as the Mac's `setVisible`); the toolbar keeps its own toggle. Ctrl+K shows the toolbox, hidden at first. Every toggle is kept per saved show (`prefs::Layout`), only once the show has a file.
- The toolbox lists the types in the workspace's order: a click picks, a double click adds (not in Show Mode), a drag reorders and stores the order.
- The cue toolbar is the Mac's six groups of joined buttons, each button 34 wide, narrower down to 16 as the window narrows (`toolbar::button_width`).
- The list (`ui/cue_list.rs`) has the Mac's columns, measured: status 64, number 46, the name taking the rest (never under 60; the time columns give up room first so it keeps 160), target 42 or the widest patch name it shows, pre-wait 72, duration 84, post-wait 72, continue 30, each with 3 between, 4 before and 18 after for the scroll bar; status and time columns scale with the row size (20, 24 or 34 points).
- A group's cues are in a box over the Name column in its mode's colour; a playlist's next cue has a pointer on its box. The bands run to the foot of the list, with three spare rows under the last cue.
- The sidebar (`ui/sidebar/`): four transport buttons (Pause yellow while a cue plays, Resume green while one is held), tabs named by their counts, then the lists (each opening to its cues, which a click selects) with New List and Open in New Window, or the active cues in 64-point rows.
- A list window (`ui/list_window.rs`, `Tool::List`) shows a list with its own selection and scroll place, drawn by the same list code: its state is traded with the workspace window's while it is drawn.
- A list window's playhead is the list's: a choice there moves it, and with the lock on each window's selection follows its moves (a move after the window opens, not while a cell is edited or its own move is on its way). A selection is the accent only in the window in front. Its title adds Show Mode as the workspace window's does.
- The row menu and the list's keys act on the list window's own selection: they are carried out with the window's state traded into the workspace window's (`Do::ActIn`, `Do::PressIn`), by the same code. A window of its own takes its own keys; windows drawn inside the workspace window (the tests) share its input, and the one last clicked has them (`keys_in`). A click on a continue cell changes that cue. It closes when its list is deleted.

## Playhead and selection
- With the lock on, a choice of cues moves the playhead to the cue chosen last, and a playhead that moves by itself takes the selection with it.
- A choice is compared with the last move asked for (`Window::playhead_asked`), not with the playhead shown: choosing another cue and the first again before the engine answers must end on the first, or GO fires the other.
- While text is edited, a hotkey is recorded, a menu is open or the button is down, the selection stays.

## Alarm, start and end
- The alarm is a card over each window's middle, drawn as the Mac's alert (`ui/alarm.rs`): the icon, a bold headline, the words and a Dismiss button. It is not a dialog: it takes no keys.
- A window asks for the Mac's 1200 x 800 plus the in-window menu bar (`window::DEFAULT_SIZE`, `MENU_BAR`); the least is the Mac's 800 x 521 plus the bar (`MIN_SIZE`). The sidebar starts hidden; shown it is 280 wide (least 250); the inspector is 320 high (least 180) and spans the window under the list and sidebar; both keep their size as the window grows and leave the list its least (`LIST_LEAST_*`).
- Where the default does not fit its monitor less a frame-and-taskbar reserve (`window::fit`; the system gives the monitor's size, not its work area), the first window is made the largest that fits, never under `MIN_SIZE`, and centred once the monitor is known; a new window without a size of its own is made that size, as the Mac fits a new window to the visible frame.
- A second instance hands its files to the first through a lock file and a local port with a token (`instance.rs`), then exits.
- The launcher (`ui/launcher.rs`) is laid out as the Mac's: a 260-wide column with the app's picture, name and version, then New, Open and New from QLab (the Mac reaches that from its menu bar, which the launcher here has none of), and the engine's state at its foot; the recent workspaces at the right by name over their folder.
- The launcher is a window of its own at the Mac's 640 x 400 (least 560 x 380), the app's first window with no workspace open;
- Window > Launcher Window opens it beside the workspaces (it goes when one opens). The first recent is chosen; a click chooses, a double click or Return opens, the row's menu has Clear Recent Show.
- File > Close of the last workspace shows the launcher; closing the last window ends the app. Both ask first while cues play, then about unsaved changes (`ui/leave.rs`).
- The app ends with a goodbye that stops the engine. Killed, it says none, and the engine plays on for the next start.
- The engine is the program beside the app's own, as cargo builds it too; tests name theirs in `EngineLaunch`.
- On Windows the shipping engine is started with `--relaunch-app <this program>`, so it starts the app again after a crash while it plays on.

## Looking at it and testing it
- `make app-shots OUT=<folder>` draws the window in both appearances at two sizes to PNGs, with no screen (`examples/shots.rs`), then each settings page and tool window. Read them after any change to what is drawn. `cargo run -p openlab-app --example shots -- <folder> settings` draws only the settings ones.
- Beside the Mac: `--example twins -- <scenario.json> <folder> [scale]` runs a Mac scenario (`mac/scenarios`) on this app and names its shots as `make ui-shots` does (see below); `--example controls -- <folder>` draws every control and state as `mac/scripts/appkit-twins.swift` draws AppKit's; `mac/scripts/compare-twins.swift` lays two such folders side by side with a difference score.
- In a twins scenario a tool window's shot is cropped to its own frame, and a `click` of `label:<words>` clicks the first thing so named, for a step with no Mac counterpart.
- `make run-app` builds the engine and runs the app on the machine's own devices.
- `tests/common` has `Rig` (client on the real engine) and `Screen` (the whole app, pressed and typed into, headless). Device time moves only by `advance`; `settle` waits until the engine has answered all.
- `tests/flows.rs` holds the operator's flows, `tests/settings.rs` those of the settings pages, tool windows and Find, `tests/store.rs` the store and the pure rules, `tests/engine_link.rs` the link and a killed engine.
- The tests start the engine beside them, built with its `test-support` feature: after changing the engine, `cargo build -p openlab-engine --features test-support`.
- `Ctrl` in a test is `command` and `ctrl`, or `command` and `mac_cmd` on a Mac, as the system reports it.

## Packaging (`windows/`)
- `build.ps1` (PowerShell, by hand or in CI) builds the three programs in release for `x86_64-pc-windows-msvc` with the C runtime linked in (`+crt-static`; a clean Windows 10 needs no runtime), each with resources made by `rc.exe`: version, the manifest (`openLab.manifest`: asInvoker, per-monitor DPI, long paths, UTF-8) and, for the app, `openLab.ico` (the Mac icon's artwork). `cargo rustc` links them to the program alone.
- It stages `openLab.exe` (the app, renamed), `openlab-engine.exe`, `openlab-stage.exe`, `LICENSE.txt` and `THIRD-PARTY-NOTICES.txt`, runs `verify.ps1`, then writes the portable zip and the installer (`openLab.iss`, Inno Setup 6).
- `verify.ps1`: no test-only names in any program, the engine and stage host refuse the test-only options (exit 2), one version (engine `--version`, every version resource, the workspace's), manifests and the app's icon embedded, every DLL imported on its list of system DLLs (`dumpbin`; anything else, a C runtime included, fails by name), notices complete (`scripts/third-party-notices.py check`).
- The installer is per user (`PrivilegesRequired=lowest`, `%LOCALAPPDATA%\Programs\openLab`): a Start menu entry, the `.openlab` type in `HKCU\Software\Classes` (`openLab.Workspace`, opened with `"openLab.exe" "%1"`, which a running app is handed), an uninstaller that first ends openLab's programs from its folder (the app first; the folder is put into the PowerShell command with its quotes doubled) and removes all of it but `%APPDATA%\openLab`. Its `AppId` never changes.
- The self-check (`ui/self_check.rs`, `openLab.exe --self-check <folder>`): a release build drives its own app as the operator would (new workspace, a written WAV dropped in, GO, the cue's time moves, a picture of its window, Stop All, Save, Quit) and writes `self-check.txt` (`PASS`/`FAIL` and why). If the engine's output device is gone, GO is refused as for any operator; that passes and is said. (With no device at all the engine does not start, so CI gives the runner a virtual one.)
- It acts only on the workspace its own New made (the `opened` doc of that answer). An engine that already has a workspace open when it connects (one playing on after its app went) fails the check at once and is left as it is: no goodbye that ends it, nothing added, stopped or saved.
- A question or the alarm fails the self-check; a time limit ends the process.
- A failure ends the engine with the app only when the run's own workspace is the only one open.
- A self-check shows no dialog: a refusal at start is written to its report.
- `check-installed.ps1` installs silently into a folder whose name has a quote and a space, checks the files, shortcut and registry, runs the self-check and requires `PASS played` (a refused GO fails it there), pictures the screen while the cue plays, checks nothing of openLab runs after the quit, starts the app again, uninstalls while it and its engine run, and checks nothing runs and only user data is left.
- CI's `windows-package` job installs a pinned virtual audio driver (CI only), then runs build and this on `windows-2025` (pull requests touching `engine/` or `windows/`, main, tags, on demand, Sunday nightly) and keeps the packages and pictures as artifacts.

