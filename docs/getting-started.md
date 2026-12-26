<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Getting started with openLab

openLab plays the sound cues of a live show. You build a list of cues, then press GO to run them one at a time.
It follows QLab 5's way of working, so most of what you know from there carries over.
This guide covers a first show on macOS 12 or later, and on Windows 10 or 11 (x64; see
[On Windows](#on-windows)). Every command named here is in the menu bar, and the menus show the key for each one.

## 1. Make a workspace

1. Open openLab. The launcher window lists recent workspaces; choose **File > New Workspace**.
2. Save it with **File > Save As…** into the folder that will hold the show's audio. Media inside the show's folder
   is stored by relative path, so the folder can be moved to another Mac as one piece.
3. Open **File > Workspace Settings…** and, on the Audio tab, pick the output device and check the patch routes to
   the outputs you expect. A change of device applies the next time openLab starts.

openLab autosaves while you work. After a crash or power loss it offers the autosave when the show is opened, and
**File > Recover Autosaves…** lists them at any time.

## 2. Add cues

- Drag audio files from Finder onto the cue list: one Audio cue per file.
- Or use the cue toolbar or the **Cues** menu to add a cue of any type.

The cue types in this release:

| Type | What it does |
|---|---|
| Audio | Plays a file. Trim, loop, slice and fade it on its Timing & Loops tab; set levels on its Levels tab. |
| Fade | Changes the levels of a target Audio cue, or the opacity and geometry of a target Video cue, over a time, and can stop it when done. |
| Group | Holds other cues: timeline, playlist, start-first-and-enter, start-first-and-go-to-next, or random. |
| Start, Stop, Pause, Load, Reset | Act on a target cue. |
| Devamp | Lets a looping Audio cue leave its loop. |
| GoTo, Arm, Disarm | Move the playhead to a target, or arm and disarm it. |
| Wait | Counts down a time. |
| Memo | A note in the list; does nothing when run. |
| Network | Sends an OSC message to a network patch. |
| Video | Plays a picture or movie on a stage; set its geometry and timing on its tabs. |
| Target | Gives a target cue a temporary target of its own when it runs. |

A new Audio cue routes file channel 1 to output 1 and channel 2 to output 2. A mono file therefore plays on
output 1 only until you raise the 1-to-2 crosspoint on its Levels tab.

To start from a QLab 5 workspace instead, use **File > New Workspace from QLab File…**; the original file is not changed.

## 3. Edit a cue

Select a cue and use the inspector under the list.

- **Basics**: number, name, target, pre-wait, duration, post-wait, continue mode, notes, colour, flagged, armed.
- **Target**: for a cue that acts on another cue, type the target's cue number, or drag one cue onto the other's
  Target cell in the list. The buttons beside the field clear the target and jump to it. For an Audio cue the
  target is its file.
- With the list focused, **N**, **Q** and **T** edit the selected cue's number, name and target.
- A Fade does nothing until one of its levels is switched on, on its Levels tab.

A red triangle in the list marks a cue that cannot run as it stands: a missing file, no target, nothing to fade.
The Warnings page of the Status window (**Window > Workspace Status**, or the warning button in the footer) says why, and **Tools > Find Missing Files…** (or the button on a missing file's warning) searches a folder for files
that have moved.

Undo and Redo cover every edit.

## 4. Run the show

- The playhead (the marker at the left of the list) is on the cue that goes next. Arrow keys move it.
- **GO** is the big button and the Space bar. It starts the cue at the playhead and moves the playhead on.
- **Esc** is Panic: everything fades out over the panic time. Press it twice for an immediate stop.
- The **Transport** menu has Stop All, Pause All, Resume All and Reset All, and the same actions for the selected
  cues. The sidebar's Active Cues tab lists what is running, with pause and panic buttons for each cue.
- A cue's continue mode chains it to the next: auto-continue starts the next cue with it, auto-follow starts the
  next cue when it ends.

## 5. Show Mode

**View > Enter Show Mode** locks the workspace for a performance: nothing can be edited, the cue toolbar and
inspector are hidden, and GO, the standing-by cue and its notes are drawn large in high contrast. Problems appear
as a line in the footer and in the log instead of as dialogs that could cover GO. **View > Enter Edit Mode** goes
back.

With a projector or a second display, **Tools > Turn Desktops Black** makes the desktop of every display black, so
that nothing shows behind the pictures, after a panic either. It stays black, also after you quit, until **Tools >
Put Desktop Pictures Back**. On a Mac both act on the Space you are in: with several Spaces, choose them on each.

## Show-day checklist

1. **Window > Workspace Status**, Warnings page: lists broken cues and engine warnings as they happen. It should say there are no warnings.
2. Check the footer: it shows no alarm. A lost or failed audio device shows there in red.
3. Run a cue to each output and listen.
4. Save, then enter Show Mode.
5. During the show, the Logs page of **Window > Workspace Status** has the record of every GO and every warning.

## Controlling openLab from other software

openLab listens for OSC and uses QLab 5's address space where the feature exists, so existing remotes and control
surfaces set up for QLab can drive it. Passcodes and what each may do (view, edit, control) are set in
**Workspace Settings > OSC**. The [OSC reference](osc.md) lists every address openLab answers, how to connect,
and where it differs from QLab 5.

## Where things are kept

- The show file is a `.openlab` JSON file; its format is in [`file-format.md`](file-format.md).
- **Help > Show Crash Reports in Finder** opens the folder to attach when reporting a problem.

## Newer versions

openLab needs no internet connection and by itself sends nothing. Two things ask whether a newer version is out:

- **openLab > Look for a Newer Version** (on Windows in the **Help** menu) asks once, when you choose it. It is off in
  Show Mode and while cues play.
- With **Tell me when a newer openLab is out** ticked in Preferences (off at first), openLab asks by itself some seconds
  after it starts, at most once a day. If a show is on by then, a workspace in Show Mode or a cue playing, it does not
  ask until the next start. A newer version is named in a line at the foot of the window, which you can leave alone.

Asking is one HTTPS request to the public list of openLab's releases on GitHub. The app's name, `openLab`, is all it
says: no version, no identifier, nothing about your computer or your shows, and no cookies. As with any web request,
GitHub sees the address it came from. Nothing is downloaded or installed: the button opens the release's page in your
browser. Do not change versions in the middle of a run.

## On Windows

### Installing

Each release has two packages for Windows 10 and 11 (x64):

- `openLab-<version>-windows-x64-setup.exe`, the installer. It installs openLab for you alone, in
  `%LOCALAPPDATA%\Programs\openLab`, without asking for an administrator. It adds openLab to the Start menu and
  makes `.openlab` show files open in openLab; uninstall it from Settings > Apps.
- `openLab-<version>-windows-x64.zip`, the portable copy. Unzip the `openLab` folder anywhere and run
  `openLab.exe`; nothing is installed and show files are not associated with it.

openLab is not signed: Windows SmartScreen may say it protected your computer the first time. Check the file came
from this project's release page, then choose More info and Run anyway. Nothing else needs to be installed.

The first time openLab listens for OSC, Windows Defender Firewall asks whether `openlab-engine.exe` may use the
network. Allow it on the networks your control surfaces use (usually Private); if you choose Cancel, OSC from other
computers does not reach openLab until you allow it in the firewall's settings. The same answer decides whether other
computers can join a show you share (Workspace Settings > Collaboration, off until you turn it on). While a show is
shared, its name and the computer's name can be seen by everybody on the local network, where File > Connect to Show
lists it.

### What differs

- **Ctrl** stands where the guide says Command, and the menus are in the window, not at the top of the screen.
- Video cues have no video output on Windows yet: they say so and are marked broken.
- Sleep: while a workspace is in Show Mode or a cue plays, the computer stays awake and its display stays on
  (`powercfg /requests` lists openLab while it holds them). Windows does not promise to hold off the screen saver
  as well: turn it off on a show computer.
- In Show Mode, Alt+Tab, Alt+Esc, Ctrl+Esc and Windows+Tab do nothing while openLab is in front (File >
  Preferences has the tick). The Windows key by itself still opens Start, which then has the keyboard: click
  openLab before using GO. Touchpad gestures cannot be held off: turn them off in the Windows settings.
- If the app ends unexpectedly while the engine keeps playing, the engine starts it again. Windows lets only the
  app in front bring a window forward, so the new window may come up behind others and flash in the taskbar:
  click it before using the keyboard.
- Logs and settings are in `%APPDATA%\openLab`; uninstalling leaves them.

