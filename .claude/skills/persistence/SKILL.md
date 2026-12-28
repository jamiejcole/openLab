---
name: persistence
description: "Load when changing or reviewing how a show is saved, backed up, autosaved, recovered, opened or closed, workspace templates, or per-machine settings.json (engine persist/, control/docs.rs, templates.rs; core backup.rs, recovery.rs, settings.rs). Stored media path form is skill show-file-format."
---

# Persistence: save, backup, recovery, documents, settings

Requirements: NFR-04, NFR-05, NFR-06, NFR-32, WS-03, WS-06, WS-07. Decisions are pure and live in `openlab-core` (`backup.rs`, `recovery.rs`, `settings.rs`, `media_path.rs`); file work is in `crates/engine/src/persist/`.
Every I/O function takes its directories as arguments (`AppDirs::new(root)` is injectable) and times are passed in as Unix milliseconds. Nothing here reads the clock, so tests use temp dirs and virtual time.
The wall clock (`ControlConfig::clock`) only names backups and dates what is written; it can step (NTP, a date change), so nothing measures an interval on it: autosave pacing is on `autosave_clock` and the read and save watchdogs on `stall_clock`, both monotonic and injectable.
The show-file JSON schema and the stored media-path spelling are in `docs/file-format.md` (section 4.3 for media). Wire messages for open/close/recovery are in `docs/protocol.md` ("Opening and closing workspaces").

## Must not break
- **A saved doc's workspace name is its file's stem** (`workspace_shown_name`), not the name stored in the show: the `workspaces` list, OSC `/workspaces` and `/workspace/{name}` use it, so Save As renames the doc for them and a reopened file is named the same. The stored name is untouched; a never-saved doc shows it.
- **Never overwrite a user file.** A save replaces the show file only by an atomic rename of a fresh temp file; a backup or a moved-aside stale file never replaces an existing name (`rename_no_replace`).
- **Never delete the only copy of work.** Recovery files are removed only after the save that supersedes them has been renamed into place and the folder synced. A failed save leaves them.
- **A workspace that would not load back is never written**, not even as a backup: every save, autosave and backup is checked with `load_show` (the weight included), so no file is written that its open refuses. A file is pretty unless that would pass `MAX_SHOW_FILE_BYTES`, then compact (never longer than the weight), so a workspace the engine keeps can always be saved.
- **A failed save changes nothing**: original untouched, temp file removed, the backup made for that attempt removed again (failed attempts must not rotate real backups out).
- **Stale and corrupt recovery files are moved or renamed aside, never deleted on a timestamp comparison** (file times lie on network and removable volumes).
- **No two threads write the same file at once**; no disk call stalls the control thread (see `references/writer-queue.md`).
- **Backups are ordered by the time in the file name, never by mtime**; names not in the backup form are never deleted.
- **The engine never writes `settings.json` when it could not read or preserve it.**
- **One show file is open in at most one doc.**
- **A show file from a newer openLab opens nothing and answers `show_file_too_new`** (`open`, `open_recovery`); any other file that cannot be loaded answers `bad_show_file`. The app words them differently (update openLab, or damaged), so the code must not be merged back.

## Folder layout
`<app-support>` is `~/Library/Application Support` (macOS) or `%APPDATA%` (Windows), from `dirs`.

```
<app-support>/openLab/settings.json                                       per-machine settings
<app-support>/openLab/Templates/<name>.openlab                            workspace templates
<app-support>/openLab/collab.key                                          collaboration's key pair (Windows: `%LOCALAPPDATA%\openLab`)
<show folder>/<show name> backups/<time>.openlab                           rolling backups, beside the show file
<app-support>/openLab/Recovery/<workspace-id>-<path-hash>.openlab         autosave of a saved show
<app-support>/openLab/Recovery/<workspace-id>.openlab                     autosave of a never-saved show
```

- `<path-hash>` is `path_hash`: 16 hex digits (FNV-1a) of the show path's comparison key, so it ignores case, NFC/NFD and `..`.
- Why a hash: duplicating a show keeps its workspace id, so the id alone cannot tell the copies apart. With the hash each copy has its own backups and recovery file.

## Saving (`save_workspace`, NFR-04)
1. `save_show` serialises and checks the text loads back; failure is `PersistError::Serialize` and nothing is written.
2. If the file exists and `keep > 0`, its current bytes go to the backup folder. A failed backup is a warning in `SaveReport`, not a failed save.
3. New text goes to `<name>.<pid>-<n>.tmp` beside the show file: unique per write, opened with `create_new` (never follows a symlink or overwrites another file), fsynced, renamed over the original, then the folder is fsynced (Unix, best effort). Any error before the rename removes the temp file, leaves the original and removes the step-2 backup again.
4. Backups beyond `keep` are deleted; the current recovery files this run wrote for this workspace and show path (and the pre-first-save one) are removed, only now. Files moved aside as stale stay: an earlier run wrote them and they may hold later work than the saved file.
5. Save As: the recovery file at the path the workspace was saved away from is removed too, only if this engine run wrote it. One already there at open and kept with `ignore` holds edits that are nowhere else and is never touched. A path another open workspace holds, saves to, or has an `open` reading is skipped and looked at again after the next save or autosave.
Removal waits until the new path holds every edit: at once if no edit was made while the save was written, else after the next successful save or autosave there (`Control::clear_left_autosaves`).

Details of the replace:
- **Windows lock retry.** An antivirus scanner or indexer can briefly hold the file. The rename is retried up to 5 times in all, waiting 10, 20, 40, 80 ms, only for `PermissionDenied` / `ERROR_ACCESS_DENIED` / `ERROR_SHARING_VIOLATION` / `ERROR_LOCK_VIOLATION`. Any other error fails at once. Other platforms never retry.
- **Unix mode.** The old file's permission mode is set on the temp file before the rename. Owner and group are the saving user's. Extended attributes, Finder tags, ACLs, creation date and Windows alternate data streams are lost (new inode).
- **Symlinks.** A symlinked show path: the target is replaced and the link left alone, with the temp beside the target. A link that cannot be resolved (dangling, loop) is an error, never replaced by a regular file.
- **Read-only.** A destination with no write bit is refused with `PermissionDenied` ("the file is read-only"), left untouched, and the attempt's backup is removed.
- **Leftover temps.** A crash-leftover `<name>.<pid>-<n>.tmp` is not touched by the next write. If its name is one the write would use (same pid reused), the write takes the next `<n>` (up to 16 names). After a successful save, temps beside the show file that belong to another process and are at least 60 s older than the file just saved are removed. Younger ones may be another instance mid-write.
  This process's own temps and a user's own `.tmp` files (the name must match exactly) are never removed.

## Backups (NFR-06)
- Beside the show file, in `<show name> backups` (`backups_dir(show_path)`), named `YYYYMMDD-HHMMSS-mmm.openlab` in UTC, so names sort in time order. `select_backups_to_rotate(names, now_ms, by_age)` (QLab 5's rule) keeps the newest of each minute, always (manual p. 101), and with `by_age` the newest 20 of the last hour, the newest of each clock hour for the day, then of each UTC day; names that are not backups are never selected.
  Three workspace settings decide: `backup_before_saving` (a save first copies the file it replaces; no folder is made before there is a file to copy), `backup_automatically` (an autosave of a workspace that has a show file also writes the workspace as it is into the folder; none before the first manual save) and `rotate_backups` (thinning by age after a backup is made). After every backup the older backups of each minute go whether or not rotation is on; off deletes nothing else.
- Two saves in the same millisecond get consecutive names. A backup is written and synced under a temp name, then put in place with `rename_no_replace` (a hard link, which fails on an existing name, then the temp removed; on a file system without hard links, a check then a rename). A taken name tries the next millisecond, up to 1000; all taken means a failed backup (the save warns and goes on).
- Stale recovery files are moved aside the same way (up to 100 names; all taken leaves the file in place).
- Why name order: a clock stepped backwards must not make the newest backup rotate out first.
- Rotation also removes backup temps (`<backup name>.<pid>-<n>.tmp`) left by a crash, provided the backup name is not newer than the newest finished backup (a newer one may be an instance still writing).
- `backup_keep` of earlier versions is gone from machine settings; an old file's key is dropped on load without a word.

## Autosave and recovery (NFR-05)
- `write_recovery` writes the bound recovery file atomically and never touches the show file. `discard_recovery` removes only the current file, never the files moved aside: after a save, after a Save As (at the path left) and on `close` with `discard_changes`.
- `check_recovery(dirs, workspace_id, show_path)` compares file modification times with `decide_recovery`:

| Situation | Result |
|---|---|
| No recovery file for this show path | `None` |
| Recovery newer than the show file, or the show file missing | `Offer`, carrying the parsed workspace |
| Recovery not newer (equal counts as not newer) | `Stale`: moved aside to `<stem>.<modified-ms>.stale.openlab`, pruned to the newest 5, otherwise kept until the operator deletes one (`discard_recovery`) or restores one and saves (a save leaves them) |
| Unreadable, invalid, or for another workspace | `Unusable { warning }`; renamed `.corrupt` (`.corrupt.1`, ... if one exists) so the warning is not repeated and earlier evidence is kept |

- `other_copies`: recovery files with the same workspace id but another show path (a duplicated show, or work from before the first save). Never offered to this file, never touched; reported as a `recovery_other_copies` notice at open.
- The restore flow is the protocol's: `open` answers `recovery_offer` while a newer autosave exists and nothing is opened; the client repeats it with `recovery: restore` or `ignore`.
- `restore` opens the autosave bound to the show path and dirty; the autosave file stays until a save (or the next autosave) replaces it, so a crash right after restoring loses nothing.
- `ignore` opens the saved file and leaves the autosave in place (offered again next time).
- `close` with `discard_changes` over unsaved edits removes the autosave this doc wrote of the dropped edits through the writer, after any autosave write in flight. One restored into the doc and not written since, and files moved aside, stay and are offered again. There is no `revert`, and `new`/`open` replace nothing.
- Notices: `recovery_other_copies`, `recovery_unusable`, and `load_repair` for load repairs (at most 50, then a summary pointing to the log). A repair that is also its cue's problem (a target, patch, destination or stage gone: `ValidationIssue::is_cue_problem`) is not a notice, since the cue's own problem says it.
  - Every repair, those included, is logged once the doc is installed (info, kind `document`, "on opening, <cue label>: <what>"). Refusals word the same issues as `as_refusal` (what is wrong, never a repair or a value kept).

### When the show file cannot be loaded
`check_recovery` needs the workspace id, which comes from the show file. When that file is corrupt or gone, `scan_recovery(dirs, max_entries)` lists `Recovery/` instead.
- Read-only. One entry per autosave, newest first, with the id and hash from the file name and a show name read from the file when it parses. A damaged file is still listed without a name.
- Files moved aside as stale are listed `stale: true` with the time from their name. Why: a stale file may be the only copy of newer work. `.corrupt` / `.corrupt.N` files are hidden.
- Names are parsed strictly (lower-case hyphenated UUID, optional `-` and 16 lower-case hex digits; `parse_recovery_file_name` / `parse_store_name`). Anything else is skipped with a warning.
- Bounds: at most `max_entries` returned (`MAX_RECOVERY_ENTRIES` default); newest by mtime among the first 5000 directory entries (more is `truncated`); no recursion; a file over `MAX_NAME_READ_BYTES` (4 MiB) is listed without a name instead of being parsed.
- It parses files, so it runs on the document worker, never the control thread. `open_recovery` opens one entry, dirty.
- `discard_recovery` (same selector, same worker and one-read gate) deletes exactly that file: `not_found` for no match, `command_refused` for the current autosave of an open doc, `io` when the removal fails. A doc restored from a set-aside file (`Loaded.restored_from`) removes that file through the writer after its first successful save or Save As; a restore that is never saved leaves it.
- An autosave names its show file: `core::save_recovery` writes a top-level `show_path` (UTF-8 paths only; a recovery file's name holds only a hash of the path, and a show file never has the key).
- `open_recovery` binds to that file, as `open` with `restore`, so relative media resolves, Save goes to the file and the app reopens it next launch, only when all hold: it is the current autosave, not one set aside; `decide_recovery` says it is newer than the file; `show_path` is absolute, at most 4096 bytes, and hashes to the hash in the file's name; the file reads, loads and holds the entry's workspace id; no other doc holds it.
- Otherwise it is **untitled**: a save chooses a path, the autosave stays until then, and a Save As clears the never-saved autosave of the workspace id. When it named a file that could not be used, a `recovery_untitled` notice says why. A file that does not answer holds up the whole request, as an `open` would (`io`, past the read timeout).

## Workspace templates (`control/templates.rs`, `persist/templates.rs`)
- **A name becomes a path only after `check_template_name`** (core), on every request and on `default_template` as settings are loaded. A name finds its file by listing the folder (exact, else case and form ignored), so nothing is opened, replaced or deleted outside it.
- **Only a regular file is read** (`load_template`: `symlink_metadata` first). A link is never followed or written through; rename and delete act on the link itself.
- **Saving never touches the doc**: a clone of its model, media made absolute (`absolute_media`), a fresh id, Edit Mode. An existing file is replaced atomically; a new one is put in place with `rename_no_replace`. A held file is refused (`already_open`) for save, rename and delete.
- **Machine settings follow by id** (`copy_workspace`; never `sharing`: what comes from a template is shared by nobody's choice): the source workspace's entry is copied to the template's id on save, and the template's to the new workspace's before its patches first resolve.
- **An untouched copy of a template is on disk too** (`Doc::is_only_copy`: never saved, made from a template). It is not dirty, so nothing else would hold it after a crash: its recovery file is written at the first tick, whatever the autosave box says, and again at each autosave interval if the write failed (logged once).
  - A close, a save and an asked-for quit (`goodbye { shutdown: true }`, `Engine::quitting`) remove it, so nothing is asked or offered. A signal or a closed stdin keeps it: the app is still there and opens it again. The `workspaces` list says `from_template` for the apps' reattach.
- **Two threads.** List, save, rename, delete and set-default run on `openlab-templates`, one at a time, timed by `stall_clock`; a stuck one is abandoned and answered `io`.
  - A thread changes a file only after moving the request from wanted to changing, which the timeout races to give up, so an answered request changes nothing later (a stall inside the change is reported as unknown), and no further change starts while one is stuck.
  - They never take the document slot. Reading a template for a new workspace is a document-worker job (`DocJob::Template`).
- **`new` never fails for its default** (`DocSource::New`): any failure to read it, a timeout included, opens the blank workspace built at the request, with a `template_unavailable` notice and a warn log row. While an abandoned template read is still stuck, `new` does not start another. The setting is kept.

## Documents in the control loop (`control/docs.rs`)
Request shapes: `docs/protocol.md`. `new`, `open` and `open_recovery` open another doc beside the others; nothing is replaced.
- `import_qlab` opens a workspace converted from a QLab 5 file the same way, untitled and dirty; `inspect_qlab` reads one for its report. Both are document reads on the worker (skill `qlab-import`).
- **Nothing blocks the control thread.** A save or autosave is a clone of the workspace handed to `SaveWriter`, tagged with the revision. The loop polls answers every tick and answers `save`/`save_as` only after the data is durable (a `document` broadcast with the new path and dirty flag goes first).
- Saves of one file in flight collapse in the writer (older answer `Superseded`). The loop answers the older request with the outcome of the newest save of that file whose revision is at least its own.
- A plain `save` of the same doc, file and revision as one still being written writes nothing: its answer is that one's (`start_save`), so a flood of saves is one write.
- A failed write answers `io` and changes nothing (still dirty, same path). A save of a doc closed meanwhile is answered when it finishes and changes nothing.
- **Reads run on the document worker** (`open`, `open_recovery`, `scan_recovery`). Only regular files are read: opened non-blocking (`O_NONBLOCK` on Unix) and the type checked on the opened handle, so a FIFO or device (even one swapped in after a path check) is `io`, never waited on. One such request at a time (`command_refused` for a second).
- **A read that stalls** is bounded: after `ControlConfig::doc_timeout` (20 s, on the monotonic `stall_clock`, as the save watchdog) the request answers `io`, the worker is abandoned (its late answer carries an old ticket and is ignored) and a fresh worker takes the queue. With 4 abandoned workers still stuck (`MAX_STUCK_WORKERS`), requests that read are refused with `io` until one returns.
  A timeout firing while the worker is idle (answer already in the inbox) leaves the request to that answer. An edit made while a file is read stays in its doc; the file opens beside it.
- **One show file, one doc.** `Control::holdings` is the one list of held files and their holders (`persist/held.rs`): open docs (by the file resolved at open and at each save), saves in flight, closed docs' saves still running, an `open` in flight, and template changes under way (or stalled inside one).
  - Asking never touches a disk: each holder's own thread fills in its file's key, and the asker passes the key of its own file only (spelling alone until a holder has one). A plain `save` ignores template changes, which its open doc refuses.
  - A template change resolves its own files first, then the control loop waits (never blocking) until every save and open under way has its key, and only then lets it go ahead with those holdings; past the read timeout it is refused. Saves and opens never wait.
  - Every request that opens, saves as, creates, replaces, renames or deletes a show file asks `Holdings::holder` (`open`, `open_recovery`, `save`, `save_as`, `save_template`, `rename_template`, `delete_template`); a new such request must too.
  - `open` and `save_as` of a held file answer `already_open`: first on the control thread by spelling (no disk access), then off it by the file itself (`persist::file_key`: canonical path of the file or its folder), by the document worker before it reads and the writer before it writes (`PersistError::OpenElsewhere`), and once more when a read doc is installed. Why file identity: a symlink or `/var` for `/private/var` must be caught.
- **Opening.** A show over `MAX_WORKSPACE_WEIGHT` (its snapshot would not fit one frame) is refused by `load_show` with `bad_show_file`; the doc's weight bound is counted on the document worker (`DocParts`).
- A workspace whose id an open doc already has (a copy of a show) is installed with a fresh id and dirty, with an `info` log. The requester gets `opened { doc }`; the doc's snapshot goes to the connections bound to it and the `workspaces` list to app connections.
- **The `workspaces` list.** After each wake (and at once after open/close) the loop compares each doc's id, workspace id, name, path and dirty flag with what it last listed (no allocation if unchanged) and sends `workspaces` (`doc: None`, app connections only) when they differ. A list that did not fit the outbound channel is resent at the next wake. `Control::new` lists its first doc before any of that doc's reports.
- **Closing.** The doc is removed, the requester gets its `result`, then `closed { doc }` goes out tagged with the doc (resent at the next wake if it did not fit), so the network layer writes it to the doc's connections and closes them after the result.
- **Revision and seq are per doc.** `revision` starts at 1, `runtime_seq` at 0; a connection sees one doc's.
- **Document state.** `document` (`path`, `dirty`, `can_undo`, `can_redo`): dirty is `revision != saved_revision`. Opening an autosave installs it dirty (`saved_revision = revision - 1`).
- **Autosave pacing.** Each tick, if the workspace's `autosave` setting is on, it is dirty, no autosave is in flight, the revision was not already autosaved, and `autosave_due(dirty_since, last_autosave, last_edit, now, interval)` says so, the loop hands a clone to the writer, bound to the show path (or the workspace id before the first save).
  `interval` is the machine's `autosave_interval`, 5 to 600 s, an app preference; the times are on `ControlConfig::autosave_clock`, monotonic: the system's, a stepped virtual device's own time, or a test's `ProbeTime`.
  So a wall clock stepped back does not stop autosaves and one stepped forward brings none early.
  So an autosave comes once the workspace has been left alone for the interval (`last_edit` is the first tick that saw the revision), and never later than ten minutes after the previous one (or after it became dirty) however steadily edits arrive.
  A failed autosave is logged once per run of failures and retried at the next due time. The writer drops an autosave whose revision a manual save of the same doc already made durable. An autosave's backup failure comes back with the recovery path (`Autosaved`) and is logged once per run.
- **Save As to another folder rebases relative media** (cue media and stage masks, `rebase`) so references name the same files. The copy being written is rebased first (`relink_command` on the clone), on the writer thread just before it is written (`BeforeWrite`, `prepare_move`), which also builds the catalog's index for the new folder there (`Indexed::prepare`) and counts the rebased copy's weight (counting 2,000 cues on the control thread takes several audio blocks).
  The control thread only clones the workspace for the save.
  When the write succeeds the live workspace gets the same relinks without an undo step: history is cleared, `revision` rises, the doc's clients get a `snapshot`, the media catalog resets to the new folder (every file probed again) and the workspace is clean unless edited meanwhile.
  The writer also makes a second clone of the rebased copy for that `snapshot`; it is used only if the model has not been edited since (edit count), else the snapshot clones as usual.
  If the doc is unchanged since the save began (no `DocModel::edit` since, same folder), the copy as written becomes the workspace (its Show Mode flag kept), its weight the one the writer counted, and the catalog takes up the prepared index (`MediaCatalog::reset_indexed`).
  Otherwise (an edit, undo or another save's move came between) the control thread rebases the live workspace from the folder it leaves (whether or not the copy needed it: an edit meanwhile, or an earlier save's move, may hold references the copy did not) and indexes it itself. What either lets go of (old workspace, catalog entries, history) is dropped on the document worker. A failed save drops the prepared work with it and changes nothing.
  An absolute path literally inside the new folder is made relative; one outside it is never touched (stored form: `docs/file-format.md` section 4.3). Relative references of a never-saved workspace have no folder to resolve against and are left as they are.
  For the first Save As of a never-saved show history is kept (every path was absolute; undo restores a spelling that still names its file).
- **Recent files are the app's** (WS-08): the engine keeps no list, and `load_settings` drops a `recent_files` key.
- **Shutdown** writes a final recovery file for every doc with unsaved changes, waited for, and must come before the docs are dropped (see `references/writer-queue.md`).

## Per-machine settings (WS-06, WS-07)
`default_template` (a template name; absent: blank) is set by `set_default_template`, follows a rename and is cleared by a delete.
`settings.json` is never part of a show file. Settings that travel with the show (hotkeys, the autosave and backup boxes, OSC and plain-text ports, passcode) stay in the show file. App preferences are machine settings: `autosave_interval` (seconds, 5 to 600, default 30), `log_level` (0 to 3) and `duplicate_osc_ms` (0 to 1000, default 100), read and set with `preferences` / `set_preferences`.

```json
{
  "settings_version": 1,
  "autosave_interval": 30,
  "output_device": "Scarlett 2i2",
  "buffer_frames": { "Scarlett 18i20": 256 },
  "workspaces": {
    "<workspace-id>": {
      "patches": { "<patch-id>": { "device": "Scarlett 18i20", "channels": [4, 5] } }
    }
  }
}
```
- `channels[i]` is the device channel (0-based) for logical output `i` of the patch.
- `"system": true` (written only when true) puts the patch on the system output: `{"device": "", "channels": [0, 1], "system": true}`; it plays on whichever device the system's default output is (skill `devices`). An entry with `system` and a device name is dropped with a warning on load and refused by `set_patch_mapping`.
- `buffer_frames` (AUD-21): frames per callback asked of each device by name, 16 to 1024; a device not listed gets 512. A bad entry is dropped with a warning (`load_settings`), as `set_buffer_frames` refuses it.
- `load_settings` never fails: unreadable content gives defaults and a warning; invalid entries are dropped with a warning; a preference out of its range is dropped (the default is used). Workspace and patch ids are normalised to lower-case hyphenated form. Unknown keys are ignored but kept on rewrite (`MachineSettings::extra`).
- A file that produced warnings is first copied to `settings.json.corrupt` (`.corrupt.1`, ... a few at most) before anything overwrites it.
- **Auto-map.** A patch with no entry on this machine (new workspace, show from another Mac, patch added later) is mapped to the first N outputs of the primary device, when it has at least N, and the file is rewritten atomically off the control thread.
  A new workspace has one patch, mapped to the primary device (skill `devices`). Existing entries are never overwritten. The operator's `set_patch_mapping` also rewrites the file. Default-mapping rules: skill `engine-control`.
- An entry `{"device": "", "channels": []}` means the operator cleared the mapping. It is kept, so the patch stays unmapped and is not auto-mapped.
- Output route displays (video): `workspaces.<id>.routes.<route id>` = `{display, name, width, height, partial?}` (`partial` `{columns, rows, index}`: the part of the display, absent: the whole one), written by `set_route_display` and by a new workspace's default route; no entry means no display on this machine. A damaged entry drops only itself. An older file's per-stage `stages` entries are not read. Skill `video`.
- Monitor windows (video): `workspaces.<id>.monitors.<stage id>` = `{float, x, y, width, height}` (whole points, system screen coordinates; size 1 to 16384, corner within 1000000 of the origin), written when the stage host reports a monitor window moved, resized or floated (`monitor_layout`), at most 64 a workspace; a damaged entry (bad id, out of range, over the cap) drops only itself with a warning. Skill `video`.
- Collaboration (core `settings.rs`): `collaboration.unasked` (a new computer with the code is let in without asking; absent or damaged: asked), `collaboration.guests.<key>` = `{name, rights}` (at most 64: the computers that may join shows shared here), `collaboration.hosts` = `[{key, name, address}]` (at most 32, the latest first: the computers this one has joined) and `workspaces.<id>.sharing` = `{path_hash?}` (the workspace is shared, from the file with that `path_hash` only).
  Never in a show file: opening one shares nothing and admits nobody, and a copy with the same workspace id is another file, so not shared. A damaged entry drops only itself with a warning, so it admits nobody. A private key never goes in `settings.json`, which is copied aside when damaged.
  A save to another file moves `sharing` there (`Engine::sharing_at`); a show with no file yet is shared in memory only, and kept by its first save. `hosts` is the list of the computers joined from here (`control/hosts.rs`, `remember_host`); the rest is used only by an engine that takes guests (skill `engine-control`, "Guests").
- **An external edit of `settings.json` while the engine runs is overwritten at the next rewrite** (it writes the in-memory copy).
- If the file could not be read at start (an I/O error, not "missing"), or it produced warnings and its `.corrupt` copy could not be made, the engine keeps default mappings in memory only, warns once and never writes the file (`ControlConfig::machine_writable`). If the settings thread cannot start or has stopped, mappings stay in memory with a warning.
- At shutdown the engine waits at most `DROP_WAIT` (5 s) for the settings thread's pending write. A write stuck on a hung volume is left to finish on its own, so it never holds up quit or relaunch.
- `resolve_patch(settings, workspace_id, patch, devices)` gives `Mapped`, `Unmapped` (ask the operator once), `DeviceMissing`, `ChannelsMissing` or `OutputCountMismatch` (the mapping lists more channels than the patch has outputs; fewer means the later outputs have no device output of their own). The last three leave the patch silent and its cues broken, never a crash.
- Recent files and open-on-launch (WS-08) are app-side, and so are the open cue and close cue (`settings.open_cue` / `open_cue_on`, `close_cue` / `close_cue_on`: the engine stores the rows and the app starts or offers a ticked one; the engine's `close` and the quit's `goodbye` never run a cue). A workspace's reopen at launch runs its open cue like any open (skill `mac-app`). Per-cue-type defaults are not built.

## Media paths (WS-03, NFR-32)
Stored spelling (forward slashes, NFC but for a relative path that came in another form, relative only when literally inside the show folder) is `docs/file-format.md` section 4.3. Implementation rules:
- `portable_ref(native, show_dir, style)` builds the stored `MediaRef`. Windows backslashes become `/` (relative too); on macOS a backslash is a file-name character and is kept.
- An absolute path becomes relative only when it is literally under the show folder: same components byte for byte, no case folding, no `.` or `..`. Why: a different case may be another folder on a case-sensitive volume, and `..` may pass through a symlink; deciding either needs the file system, and the control thread that stores the path never touches it. Such a path stays absolute exactly as sent.
- A path already relative is kept as written (`../Audio/x.wav` stays), so copying a cue never changes how a hand-written path reads. `resolve(media, show_dir)` is the way back.
- `comparison_key` (lexical normalisation, NFC, `to_lowercase`; not full Unicode folding) decides whether two paths name the same file on macOS/Windows (find-in-folder, relink, `path_hash`). Storing a path relative does not use it.
- Exactly two leading slashes are a network share root (`//server/share`); three or more are one root (`///x` is `/x`).
- A drive-relative `C:foo` is not absolute: a relative name whose first component is the literal `C:foo`. It resolves inside the show folder to a file that does not exist, so the cue shows missing. It never reads the current directory of drive C.
- Non-UTF-8 file names cannot be stored in JSON and are skipped (and counted) when scanning.
- Where the engine converts client-sent paths (`Command::prepare`): skill `edit-commands`. Missing-file detection and relink: skill `media-files`.

## References
- `references/writer-queue.md`: read when touching `persist/writer.rs`, the writer's coalescing, stall watchdog, shutdown final write or `SaveWriter` drop behaviour.
