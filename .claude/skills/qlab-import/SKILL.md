---
name: qlab-import
description: "Load when changing or reviewing the new workspace from a QLab 5 workspace file (.qlab5): the keyed-archive reader and converter (core src/qlab/), the inspect_qlab and import_qlab requests (engine control/qlab.rs), its fixtures, fuzz target or tests."
---

# New workspace from a QLab 5 workspace file

The operator picks a `.qlab5` file; openLab makes a **new, unsaved** workspace from it. There is no import into an open workspace. The file is read, never written, and never through OSC or a running QLab (owner, 2026-11-26).

## Where it lives
- `openlab-core` `src/qlab/`: pure, bytes in. `plist.rs` reads binary property lists lazily (one object at a time by index; strings, data and collections are borrowed from the input, and what is made of them is charged to the import's budget); `archive.rs` reads `NSKeyedArchiver` archives over it; `convert.rs` maps QLab to openLab; `report.rs` holds the report and the choice types the protocol carries; `mod.rs` holds `read_qlab`, `QlabImport::finish` and `apply_qlab_choices`.
- Engine `control/qlab.rs`: the document worker reads the file (size-capped, regular files only, as `open` does), looks for media, and the control thread stores the device choices when the doc is installed.
- Protocol: `inspect_qlab` and `import_qlab`, `qlab_report`, error codes `not_qlab_workspace`, `qlab_too_old`, `qlab_too_new` (docs/protocol.md, "Opening and closing workspaces").
- The field-by-field mapping, the enum values and the fixture that shows each: `references/mapping.md`.

## Must not break
- **Any input is converted or refused, never a panic, a hang or unbounded memory.** Every offset, length and reference is checked; no unchecked indexing. A file can point many references at one object, so each limit bounds what is made of the file, not its size. Limits:
  - `MAX_QLAB_FILE_BYTES` (the show-file limit); `MAX_STRING_BYTES` per string; `MAX_QLAB_CUES` cues; `MAX_GROUP_DEPTH` nesting (deeper cues are left out with a note).
  - `MAX_WORK` over the whole import: an object read costs 1, a string read its bytes, each member of a collection listed 1; spent, the file is `too complex`. Measured on the QLab-saved fixtures: about 50,000 for the settings, then 1,000 to 4,000 a cue and 15,000 a Fade, so a show of 20,000 cues fits unless most are Fades.
  - `MAX_KEPT` (the show-file limit) bytes kept by the converted workspace: its strings, crosspoints, outputs, gangs, slices and OSC arguments are charged as they are made; past it the workspace could not be saved, so it is refused (`too large`).
  - Per list read (`archive.rs`): `MAX_FIELDS` (1024) fields an object, `MAX_ITEMS` (65,536) members an array or dictionary; a dictionary key over `MAX_KEY_BYTES` is skipped unread.
  - Per workspace: `MAX_QLAB_PATCHES` (64) audio patches and as many network patches, `MAX_ROUTES` video outputs, `MAX_STAGES` stages, `MAX_QLAB_LISTS` (256) cue lists and carts; more is refused. Per cue: `MAX_SLICE_MARKERS` slices (the rest left out with a note), a fade's cells once each.
  - Kept text is cut to openLab's limits with a `truncated` note: cue numbers and names to `MAX_CUE_NAME_BYTES`, notes to `MAX_CUE_NOTES_BYTES`, an OSC message to `MAX_NETWORK_STRING_BYTES` and `MAX_NETWORK_ARGS` arguments, workspace, list, patch, output and stage names to `MAX_NAME_SCALARS`; QLab ids and class names to 256 bytes; a media path over the stage link's `MAX_PATH_BYTES` is no path.
  - Last, `read_qlab` refuses a workspace whose weight would pass `MAX_WORKSPACE_WEIGHT` (so its snapshot fits a frame, and its show file fits: compact when pretty would not), or a report whose message would pass `MAX_SERVER_FRAME_BYTES` (`too large`), counting the JSON without building it. Placeholders are still in, so the operator's deletes only shrink it.
  - `MAX_ARCHIVES` (4) archives opened: the file and the cue-list archive held in it as data.
- Refusals: not a property list, not a keyed archive or no cue lists: `not_qlab_workspace`; a version below 5, or cue lists with no version: `qlab_too_old`; a required minimum version above 5: `qlab_too_new`; damaged data or a limit: `bad_show_file`.
- A cue any of whose data cannot be read (its own fields, colour, flags, triggers, or anything below it) becomes a placeholder (reason `damaged`) named by its own type ("Group" for a group; "Cart" only for a cart); what was read inside it (children, their ids, numbers, targets, placeholders and notes) is rolled back, so the cue map (`QlabImport::cues`) names exactly the cues in the workspace. Its siblings and its group convert as usual. Only limits stop the whole read.
- **Every id is new** (from the caller: core draws no randomness); QLab unique ids are kept beside them (`QlabImport::cues`, `patches`, `routes`) for targets, choices and the report. A cue id seen twice (a cycle or a shared cue) is left out the second time with a note.
- Targets resolve once every cue is converted; one that did not convert, or that a delete removed, becomes none (`apply_qlab_choices`). A Target cue's new target is found by its number. Either may be a cue list or cart, a cue coming first.
- The converted workspace goes through `repair` as a load does; its warnings are the new doc's `load_repair` notices. The fuzz target asserts that whatever converts saves and loads back.
- OSC access passcodes are never imported: the workspace gets a new passcode as `new` gives one (`OscAccess::new_workspace`, seeded from the id source).
- The new doc is untitled and dirty. Media resolve next to the `.qlab5` file (QLab's relative path), then at QLab's last known path, else the path next to the file is kept and shows missing (relink as usual). They are stored absolute: an untitled workspace has no folder.

## The operator's choices (`import_qlab`)
- Each unsupported cue (`qlab_report.unsupported`) is deleted or kept as a placeholder; one not named gets `other_cues` (absent: placeholder), so the apply-to-all buttons need no list (which a big show could push past the client frame limit). A placeholder is a red Memo keeping number, name, notes, pre-wait, post-wait and continue mode; with no name it is called "QLab <type> cue (not converted)". Deleting a group's child leaves the group.
- A cart (a top-level list of group mode 5) becomes a cart: `cartRows` and `cartColumns` (absent: 4, held at 1 to 15), each cue's tile from `cartUniqueIDs` (a tile and a cue unique id, the tile as two whole numbers, either side of the pair), the rest and any tile off the grid or taken placed by `cart::place`, continue modes cleared.
  - Load repair then grows a grid too small for its cues and opens a cart holding a Group as a list (warning `CartOpenedAsList`). It is no unsupported cue and has no placeholder. A group of mode 5 below the top level is still a placeholder, reason `cart`. A file whose lists are all carts gets an empty list first (`finish`'s `list`).
- Audio patches: a listed patch with a mapping is stored for this machine as `set_patch_mapping` stores one; listed without one it is stored cleared (left unmapped, so the default mapping does not map it); not listed it is mapped as any new workspace's patch.
- A mapping's channels are cut to those the device it plays on has (the system output: the default device) before it is stored: a QLab patch often has more cue outputs than the Mac's output has channels, and the patch keeps the first ones as the default mapping does. A mapping this machine cannot use when the doc is installed (the device gone since) is stored cleared and logged.
- Video outputs: a listed output with a display (a `list_displays` id) is stored as `set_route_display` stores one; anything else has none. A display not listed is logged.
- The QLab device's id (Core Audio UID) is in the report; `list_devices` gives names only, so the app matches by name.

## Fixtures and tests
- QLab-saved workspaces are **never committed** (QLab may store identifiers of the Mac that saved them; owner, 2026-11-26). They live in the ignored `engine/fixtures/qlab/<name>/` (the `.qlab5` and its `audio/`, `video/` media) on the machine that made them; the main checkout keeps a copy.
- CI tests need no QLab file: garbage, every truncation and corruption of a small archive shaped like a workspace (the fuzz seed `engine/fuzz/qlab-seeds/`, written by a script, not by QLab), counts outside the file, the size limit, the choices on an openLab workspace (`engine/crates/core/tests/qlab.rs`).
- Also in CI, hostile files built in code by the keyed-archive writer `engine/crates/core/tests/common/qlab_archive.rs` (shared huge strings, lists past each limit, kept bytes past the show file, a workspace or a report past the frame limit, damaged cues), with a thread-local heap count bounding what a read allocates (also `tests/qlab.rs`).
- Through the engine in CI: a non-QLab file refused, and an archive built by the same writer imported (media by the last known path, an absent device left unmapped, a display this machine lacks left none) (`tests/control/docs.rs`).
- Converter correctness is proven by the local tests, `#[ignore]`d with the reason "needs the local QLab-saved fixtures": one per fixture in core, and the engine's import (new unsaved doc, media found next to the file, device choices stored). They fail, never pass, when the folder is missing. Run them before a merge on a Mac that has the fixtures: `cargo test -p openlab-core --test qlab -- --ignored` and `cargo test -p openlab-engine --test control qlab -- --ignored` (from `engine/`).
- Fuzz target `qlab` (`make fuzz`; seeds `engine/fuzz/qlab-seeds/`: `mic-cues.bin` is the file `a_mic_cue_imports_with_its_input_patch_channels_and_levels` builds, which checks it).

## Remaking the fixtures
QLab 5.6.5 on the Mac, unlicensed. QLab has no OSC to make or save-as a workspace, and some fields (hotkeys, wall clock, load time, fade shapes and domains, extra patches) have no OSC address, so:
1. Media: `python3 scripts/qlab-fixture-media.py /tmp/qlfx/<name>` (tones and an image of our own).
2. Write a minimal keyed archive at `/tmp/qlfx/<name>/<name>.qlab5` (not under the home folder, so no user name is stored). Its root dictionary holds `workspaceName`, `uniqueID`, `QLabShortVersionString`, `QLabBuildNumber`, `QLabRequireMinimumVersion` (a `QLabVersion` object, not a dictionary), and:
   - `settings` holding only `OSC Access`, with a no-passcode entry of mask 15 and `allowRemoteConnections` true (else QLab answers nothing, or `denied`);
   - `cueLists`: a nested archive whose root is a `GroupCue` of mode 3 holding one `GroupCue` of mode 0.
3. `open -a QLab` it, then drive it over OSC on UDP 53000 (replies to 53001; send `/alwaysReply 1`): `/workspace/{id}/new {type}` makes a cue after the selected one, `/workspace/{id}/cue_id/{id}/{property} value` sets a property, `/workspace/{id}/move/{cue} {index} {parent}` nests it, `/workspace/{id}/save` saves. `/new list` and `/new cart` stop QLab with an alert (unlicensed): make extra lists by editing the file.
4. For fields with no OSC: edit the saved archive's objects directly (Python `plistlib`; fields QLab stores as objects must stay objects), then open it in QLab again and `/save`, so the fixture is what QLab makes of it. Point extra audio patches at a device this Mac lacks: QLab hangs opening a loopback device.
5. Scrub: blank every `F53Alias` `bookmark` (it names the volume), replace this Mac's audio device names, zero the display vendor, model and serial numbers; check every string in both archives. Open the scrubbed copy in QLab once (without saving) to see it still loads and finds its media.
6. When QLab shows an alert, `/usr/bin/log show --predicate 'process == "QLab"'` names the exception.

## The app's side
- File > New Workspace from QLab File… (directly under New Workspace; `AppController+QlabImport`, off while any workspace is in Show Mode: its windows are modal) picks a `.qlab5`, sends `inspect_qlab` on the app connection (`EngineSession.inspectQlab`, through the document gate), then, Show Mode checked again after the engine answers, `QlabImportController`.
  - One modal window, `StandBack.runModal`): the unsupported-cues step only when the report lists any, then the outputs step.
  - `import_qlab` follows; the doc opens as a new, unsaved workspace and `QlabNotesController` shows the counts (cues only: a cart is in none of them) and each note as its cue's number and name and the engine's `detail`, one plain sentence (the engine words every note; key map entries as the action, e.g. the shortcut for cycling the target type), with Save Notes… writing plain text.
  - A refusal is an alert in our words (`qlab.error.*`).
- Logic is in `QlabImportModel.swift`: rows start as Delete; the default button is Delete All (all Delete), Leave All as Placeholders (all Placeholder), Continue once they differ (the other bulk button goes). Uniform rows send `other_cues` and no list; mixed rows send the cues not of the majority action (a tie goes to placeholder).
- Outputs: audio by `device_name` against `list_devices` (exact, then ignoring case), a system-output patch to System Output, video by `screen` against `list_displays` names; tags Matched / Device not found (see below). A mapping takes channels 0..min(outputs, device channels).
- Notes carry a `severity`, from their kind unless the note says otherwise where it is made: error for what changes how a cue sounds, shows, starts or targets, or leaves a cue out (a cue's hotkey or video settings, curve defaults, an OSC message cut, video output rotation); 
  Warning for adjustments and settings that keep what plays (passcodes, the workspace key map, levels folded, names, numbers and notes cut). The notes sheet is a table, one row a note, as tall as its wrapped text, with an error or warning icon.
- The outputs step's table has a Type column (Audio, Video) and the device column is headed "openLab Output"; a row reads Matched (green) whenever it has a device or display, chosen by the operator or found by name, and Device not found (orange) when it has none.
- The unsupported-cues table's QLab cue type column shows the report's `qlab_type`, which the engine words (`type_words`: Light, MIDI File, Cart, ...; never a class name).
- Tests: `QlabImportTests` (the real-engine import skips without `engine/fixtures/qlab`; the outputs step and notes sheet are read from the committed `engine/fixtures/qlab-synthetic/outputs-and-notes.qlab5`, written by the core test builder); scenarios `qlab-import-dark|light` (`focus` `qlab-import`, `qlab-notes`, scenario key `qlab_file`).
