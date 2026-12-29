<!-- SPDX-License-Identifier: GPL-3.0-or-later -->
# Changelog

Each release lists what an operator would notice. Versions follow `MAJOR.MINOR.PATCH`; until 1.0.0 the show-file
format may change between releases, and openLab is not yet meant for production shows.

## Unreleased

- Workspace Settings: General is three pages, General, Files and Display, and the explanations under settings are
  shorter or gone, in Preferences too.
- Mac: a show folder made by a save has openLab's own folder icon.
- Mac: the app is called openLab, without its version, in the Dock, Finder and Open With. A new version takes the old
  one's place; an "openLab 0.1.0" from before stays until you delete it.
- A new rate, or keeping the pitch or not, is heard at once in a cue that plays; before, only from its next start.
- openLab can tell you that a newer version is out: tick it in Preferences (off at first), or choose Look for a Newer
  Version in the app menu (Help on Windows). It never looks during a show, and downloads and installs nothing.
- Tools > Turn Desktops Black: the desktop of every display black behind the video, and Put Desktop Pictures Back
  to have what was there before, also after a restart. On a Mac both act on the Space shown.
- VoiceOver and Narrator read the cue list, carts and transport buttons: a row says its cue, state, target and times,
  GO names the cue it fires, and a cue that breaks, Show Mode and a lost engine are told once each.
- Cue lists and carts can be put in another order: drag one up or down in the sidebar.
- Templates for whole workspaces: save a workspace as a template, open a new copy of one, choose the
  default, rename and delete (File menu and the launcher's Templates tab). A right click on a template also shows its
  file in Finder or Explorer and exports a copy. An untouched copy survives an engine crash.
- Windows packages: an installer for the current user (Start menu entry, `.openlab` show files open in openLab, an
  uninstaller; no administrator) and a portable zip. Neither needs anything else installed.
- More OSC addresses for remotes: move any list's playhead by number, id, step or sequence, or take it off every cue;
  change the current cue list; panic over a time of your choice; `/go/{number}`; lists of cues in short forms;
  flip a cue's switches with `toggle`; `/thump`, `/basePath` and `/doubleGoWindowRemaining` (`docs/osc.md`).
  **A custom address of a show that is now one of these is removed when the show opens**, and the Warnings page names
  the address and the action that lost it: give that action another one in Workspace Settings.
- An OSC remote can ask to be told of what happens: `/listen` for every GO, cue start and stop, playhead move and
  whole-show pause, resume, panic, stop and reset, or only some of them, with QLab 5's addresses; `/ignore` ends it
  (`docs/osc.md`). A custom address called `/listen` or `/ignore`, or one of those after them, is removed as above.
- An OSC remote can move a cue's number, time or level by a step from what it is now: `/cue/5/level/0/0/+/3`, or
  `/cue/5/preWait/- 0.5`; a list of choices goes round (`docs/osc.md`, Steps). A custom address called like one of these
  is removed as above.
- An OSC remote can ride a cue's levels, playback rate, opacity, translation and scale without editing the show: with `/live` last, as
  in `/cue/5/level/0/0/live -12` or `/cue/5/level/0/0/+/live 3`, the cue that plays follows at once, nothing is saved
  or undone, and its next start is as saved. It needs only the Control right and works in Show Mode; a read gives what
  is heard or seen (`docs/osc.md`, Live values). A custom address called like one of these is removed as above.
- An OSC remote can edit and save the workspace: `/new`, `/move`, `/delete`, `/delete_id`, `/renumber`, `/undo`,
  `/redo` and `/save`, and read and switch Show Mode with `/showMode` and `/toggleEditShowMode` (`docs/osc.md`). All need
  the Edit right, and those that add, move, delete or number cues, undo and redo are refused in Show Mode. What is half typed in the app as a remote turns Show
  Mode on is stored first, or named if it cannot be. **A custom address of a show called one of these (a
  button that sends `/save` or `/undo` for GO, say) is removed when the show opens**, and the Warnings page names the
  address and its action: give that action another one in Workspace Settings.
- On Windows the computer and display stay awake in Show Mode and while cues play, and the engine starts the app
  again if it ends unexpectedly during a show.
- Override Controls has two network output switches, to other devices and to this computer, as it has for input. A
  switch that is off also holds back the replies, updates and events for OSC remotes of that kind, except the
  answers about the switches themselves. **The OSC address `/overrides/networkExternalOutputEnabled` and its toggle now
  mean other devices only**; before, they stopped what goes to this computer too. A show or remote that counts on
  that sends `/overrides/networkLocalOutputEnabled` as well (`docs/osc.md`).

## 0.1.0 (beta 3, 2026-12-08)

- Fade and Reset cues can act on an output patch: fade a patch's levels while cues play through it, and reset
  it to its saved levels. A Cue/Patch pop-up in the inspector, and a key to switch between them.
- Live fade preview (Tools menu, or a Fade's Preview button): edits to a Fade cue are heard and seen at once on
  its playing target.
- A cue's built-in fades follow the place in the file being played, so every pass of a loop or slice fades.
- The stage editor: a grid with modes and an anchor, a Warping tab (corner pin, mesh warps in Perspective,
  Linear and Bézier), edge blends between overlapping regions, and stage masks.
- A workspace can start a cue when it opens and another when it closes.
- Time & Loops: a play count or an endless loop for a cue with no slices; its time counts through every pass.
- Several ducks of one cue no longer add up: the deepest one wins.

## 0.1.0 (beta 2, 2026-12-07)

- Timecode cues: send LTC on an audio output channel at any of the usual frame rates, from a start time to an end
  time or until stopped.
- A GO that swaps one picture for another shows no black frame and leaves no gap in the sound; pictures change
  together with their sound.

## 0.1.0 (beta 1, 2026-12-01)

- The disk image opens as the usual drag-to-Applications window; the licence texts moved into the app (Help > Licences…).

- Video cues: stages with regions, output routes on each Mac's displays, a stage window per stage, alignment
  guides, geometry and fades of pictures, and a black backstop over displays a stage covers.
- New Workspace from QLab File: makes an openLab workspace from a QLab 5 workspace file, listing the cues that
  cannot be converted; the file is not changed.
- A Geometry tab with 3D orientation, and Fade cues that turn pictures and move them along motion paths.
- Target cues, which give another cue a temporary target.
- Cue-editing keys, editing several selected cues at once, and Paste Properties.
- Audio patches with one to 128 cue outputs, each patch playing on its own device, and a patch editor.
- Auto-load, skip if disarmed, cue colours, trigger enable, and duck or boost others.
- Fade cues: QLab-style custom curves and a stop-target-when-done option.
- A Find Missing Files tool, and clearing the recent workspaces list.
- A settings window, a menu audit, Video settings, a wording pass on alerts and warnings, and faster cue selection.
- A disk image that opens laid out, with first-open steps in the README.

## 0.0.1 (2026-11-12, tag v0.0.1)

The first release: a macOS app (12 Monterey or later, Apple silicon and Intel) with its own playback engine.

- Cue lists with Audio, Fade, Group, Start, Stop, Pause, Load, Reset, Devamp, GoTo, Arm, Disarm, Wait, Memo and
  Network cues, following QLab 5's behaviour.
- Audio cues: trims, loops, slices, built-in fades, per-cue levels and routing through audio patches.
- GO, panic, pause, resume, load and preview; pre-waits, post-waits, auto-continue and auto-follow.
- Show Mode for performance, with errors shown without dialogs.
- Autosave and recovery after a crash, rotating backups of the show file, relinking of moved media.
- OSC control using QLab 5's address space where the feature exists, with passcodes.
- Pre-Show Check, a show log, and warnings for cues that cannot run.

Distributed as a `.dmg`, ad-hoc signed: macOS asks for confirmation the first time the app is opened.
