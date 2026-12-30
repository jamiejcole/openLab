# openLab show file format

Status: format version **9** (openLab v0.0.1).

An openLab workspace is one UTF-8 JSON text file with the extension **`.openlab`**, meant to be readable and diffable. The Rust model in `engine/crates/core` (`model.rs`, `cue.rs`, `show_file.rs`, `validate.rs`) is the source of truth; `engine/fixtures/show/v9-example.openlab` is the loadable current-version example (every cue kind and group mode).

IDs like `AUD-07` are labels of a requirements list that no longer exists; the text beside each says what holds.

## 1. Conventions

- **Layout.** openLab writes pretty-printed JSON with two-space indentation, `\n` line endings and a
  trailing newline. Fields are always written, always in the order listed below, so saving the same
  workspace twice produces identical bytes and diffs stay small. A workspace whose pretty text would
  pass `MAX_SHOW_FILE_BYTES` (deep groups indent every line) is written compact, on one line: that is
  never longer than its weight, so every workspace the engine keeps can be saved.
- **Names.** All keys and string enum values are `snake_case`.
- **Enums.** An enum with no data is a plain string (`"color": "red"`). An enum whose variants carry
  data is an object with a `"type"` key naming the variant, plus that variant's fields
  (`{"type": "playlist", "loop": true, "shuffle": false}`).
- **Optional values** are written as `null` when absent.
- **Ids** are UUIDs in lowercase hyphenated form (`"7d1c…-…"`). openLab never derives behaviour from
  an id's value; it only compares them. Ids are stable for the life of the object.
- **Times** are seconds as JSON numbers (`f64`), from 0 to 24 hours (86 400 s) unless a field says
  otherwise. Integers are accepted (`2` = `2.0`).
- **Levels** are decibels (`f64`). `-120.0` or lower means silence; openLab writes `-120.0`. The highest level is `+12.0`.
- **Indices** (cue outputs, file channels) are 0-based integers. A patch or cue has at most 128 cue outputs and a file at most 64
  channels.
- **Mute** flags sit beside a level and keep it, so unmuting restores the level.

### What the reader accepts

- **Unknown keys are ignored** (dropped on the next save). A file with a higher `format_version` is still refused.
- **Missing keys are an error**: every field below is required unless it says otherwise. The
  exception is a key inside `settings.hotkeys`: a missing one reads as no key (`null`), but for those §4.2 gives a default.
- A leading UTF-8 byte-order mark and `\r\n` line endings are accepted (files edited on Windows).
- Windows absolute media paths are converted to forward slashes (see §4.3).
- Files larger than `MAX_SHOW_FILE_BYTES` (64 MiB), or nested deeper than the JSON parser's limit of 128 levels, are refused. Loading never panics or hangs on any input.
- A file whose workspace weighs more than `MAX_WORKSPACE_WEIGHT` (its compact JSON plus room for what a snapshot says about each cue, patch and list; `docs/protocol.md` §1) is refused: no snapshot of it would reach the app. A save checks the file it writes as an open does, the weight too: a save of a workspace over it fails and writes nothing (the engine keeps every workspace within it, so this is only reached when a Save As into another folder re-spells relative media references to longer ones).

## 2. Versioning and migration

The top level of every file is:

```json
{
  "format_version": 9,
  "workspace": { … }
}
```

- `format_version` is an integer, 0 or greater, and stays at its current value until v1.0.0 (CLAUDE.md "Contracts").
- An autosave (a file in the engine's recovery folder, never a show file) also has a top-level `show_path`, the absolute path of the show file it belongs to, after `format_version`. A reader of the workspace ignores it like any unknown key, so it needs no version of its own.
- **Newer than supported:** refused with a message naming both the file's version and the newest supported. openLab never guesses at a higher version.
- **Older than current:** upgraded in memory one version at a time through the existing chain (`vN_to_vN+1` in `show_file.rs`, each a pure function over the JSON document with a fixture of the old version in `engine/fixtures/show/`). The file on disk is rewritten, in the current version, only when the user saves. A new required key also goes into the last step so older test shows still load.
- The v9 step also turns a Fade cue's `curve` name into a Fade cue curve (§5.2) that moves a level the same way, in the linear domain: `linear` both shapes `linear`, `equal_power` both `parametric` at 1, `s_curve` both `s_curve`; `logarithmic` and `exponential`, which a Fade cue no longer has, the default curve.
- Migration notices: some steps warn once instead of guessing (see §3, "Migration notices"). Two non-obvious rules: the removed global master is dropped, never folded into patch levels (QLab 5 has no global master), and a Fade aimed at a Group changed meaning (absolute to relative, v3) in a way no upgrade can preserve, so such files warn.

## 3. Loading, validation and refusal

After parsing and migrating, openLab checks the workspace. Problems that make the show ambiguous
**refuse the file** with a reason; everything else **loads with warnings** that name the affected
cue, and the cue shows as broken where it cannot run.

| Problem | Result |
|---|---|
| Malformed JSON, wrong types, missing keys, unknown cue type | Refused (message includes line and column where possible) |
| Two cues, cue lists, patches or network patches with the same id | Refused |
| Cues nested more than 32 levels deep (a top-level cue is level 1) | Refused |
| A Start that would start itself again: through a chain of such cues of any length, or by starting a group that contains it | Warning; the cue still runs (a timed loop is legitimate) and the cue engine bounds such cycles at run time (skill `cue-engine`) |
| Two cues with the same `number` | Warning; the later cue (list order, then depth-first through groups) loses its number |
| `second_trigger` is `"play_next"` or `"play_previous"` on a cue that is not a Playlist group | Warning; kept, but a second trigger does nothing until the cue is a Playlist group |
| An empty `number` (`""`) | Treated as `null`, no warning |
| A target that does not exist, targets the cue itself, or is the wrong kind of cue | Warning; the target is kept and the cue shows as broken |
| A Target cue's `new_target` that does not exist, or that its target cannot act on | Warning; it is kept and the cue shows as broken (also without a number or with none set, which load without a warning) |
| An Audio or Timecode cue's `patch` or a Network cue's `destination` does not exist | Warning; the cue shows as broken |
| A Mic cue's `patch` does not exist | Warning; the cue shows as broken. An `input_patch` that does not exist loads quietly and the cue shows as broken (`input_patch_missing`) |
| A play count (§5) that is not a whole number 0 to 4294967295 or `"skip"` | Refused (wrong type) |
| Every slice of an Audio or Video cue inside its trims has the play count `"skip"` | Loads as it is, no warning; the cue shows as broken (`nothing_plays`) once its file is read |
| A Video or Text cue's `stage` does not exist | Warning (`StageMissing`); kept, and the cue shows as broken. A `stage` of `null` ("none") loads quietly and the cue shows as broken |
| Two output routes with one id, or two regions (of any stages) with one id | Refused (`DuplicateRouteId`, `DuplicateRegionId`) |
| An output route's size outside 1 to 30000, or its rotation not 0, 90, 180 or 270 | Warning (`RouteSize`, `RouteRotation`); the size clamped, the rotation set to 0 |
| More than 64 output routes, or more than 16 regions on a stage | Warning (`TooManyRoutes`, `TooManyRegions`); the extra ones dropped |
| A region not wholly inside its stage | Warning (`RegionBounds`); shrunk to the stage if larger, then moved inside |
| A region naming an output route the file does not have | Warning (`RegionRouteMissing`); it has no route |
| A region's `warp` of the wrong shape or type, with mesh splits not a power of two from 1 to 32, the wrong number of points, a point off its route or links out of order; or warps past 40000 points or 32 warped regions in the workspace (the last regions' dropped) | Warning (`RegionWarp`); the region is unwarped. The show opens |
| An output route's `warp` that is not a known kind | Warning (`RouteWarp`); Perspective. Another type (a number) refuses the file |
| A cart's `rows` or `columns` outside 1 to 15, or too few tiles for its cues; a cart's cue with no `cart_position`, one off the grid or one another cue of the cart holds; a cart's cue that continues; a `cart_position` on a cue not on a cart's tile (§4.6, §5.1) | Warning (`InvalidValue`: `cart.rows`, `cart.columns`, `cart_position`, `continue_mode`); the size clamped, then grown (rows first) until every cue has a tile; the cue moved to the first free tile, row by row; the continue mode set to `do_not_continue`; the stray position dropped. A size that is not a whole number from 0 to 65535 refuses the file |
| A list's own `settings` out of range, as on a cue (§4.6) | As the cue's field, said of the list with no cue id (`InvalidValue`, `InvalidTime`, `InvalidLevel`, `InvalidHotkey` or `TooLarge`, the field after `cue_lists.`). A hotkey the workspace's key map has warns as a cue's does (`HotkeyUsedByWorkspace`): the workspace's key wins |
| A cart holding a Group cue, or more than 225 cues (§4.6) | Warning (`CartOpenedAsList`); it opens as a cue list with all its cues, their tiles dropped |
| A cue's `triggers.timecode` field out of range, or a cue list's `timecode` channel, `lookback` or `freewheel` out of range or a MIDI device name that cannot be stored (§4.6, §5.1) | Warning (`InvalidValue`, the field); the trigger switched off and put in range; the list's value put in range (not a number: the default) or the name dropped. An edit with such a value is refused. An unknown timecode kind, format or choice refuses the file |
| A Video cue's geometry number outside its range (§5 `video`), or an `orientation` that is not a unit quaternion | Warning (`InvalidValue`, the field); clamped; the orientation made of length 1 (upright where it has no length). A `layer` that is not a whole number 0 to 65535 refuses the file (wrong type) |
| A Fade cue's `geometry` number outside its range or not finite, or its `orientation` not a unit quaternion (§5 `fade`) | Warning (`InvalidValue`, `geometry.<field>`); clamped (not finite: the untouched value); the orientation made of length 1 (upright where it has no length) |
| A time below its minimum or above its maximum (24 h unless stated) | Warning; clamped |
| A level above `+12` | Warning; set to `+12` |
| A Fade cue's input level (`levels.input_db`) above 0 dB | Warning; set to 0 dB |
| A level below `-120` | Set to `-120` silently (same meaning) |
| A level above the workspace's `output_max_db` | Warning; set to it (a Fade cue aimed at a Group holds changes in dB and is not limited; every other Fade cue is) |
| A level between `-120` and the workspace's `output_min_db`, or at it | Set to `-120` (it was silent anyway); one warning for the whole file (`LevelsBelowMinimum`, no cue). Not for a Fade cue aimed at a Group |
| `output_max_db` or `output_min_db` outside its range | Warning; clamped into it |
| An OSC `float` argument too large for 32 bits, or `null` | Warning; set to `0` |
| A Network cue's `address` is not a valid OSC address, or its arguments are too many or too large (skill `osc`), or its fade's message lacks its `#v#` (or `#x#` and `#y#`) | Kept; the cue shows as broken until it is edited |
| An Audio or Video cue's `end_time` not after its `start_time` | Warning; `end_time` cleared (play to end) |
| An Audio or Video cue's `end_time` less than 50 ms after its `start_time` (`MIN_SLICE_SECONDS`) | Warning; `end_time` moved to `start_time` + 50 ms (QLab 5's shortest trim) |
| A Fade cue's `curve` with a value out of range (§5.2 "Fade cue curve": a parameter outside 0.01 to 100, more than 64 points, a point outside the graph, on an end or out of time order) | Warning (`InvalidValue` naming `curve`); both shapes become the default, the audio domain is kept. An edit, add or paste carrying one is refused |
| An Audio cue's `fade_shape` with a value out of range (§5.3: a shape a Fade cue curve may not hold, or a `type` other than `linear` or `custom`) | Warning (`InvalidValue` naming `fade_shape`); it becomes `null`, so the fades follow their curves. An edit, add or paste carrying one is refused |
| A group's `crossfade` with a value out of range (§5.3 `group`: a `duration` below 0, over 86400 or not finite, a shape a Fade cue curve may not hold, `start` and `end` outside `0 <= start < end <= 1`) | Warning (`InvalidValue` `crossfade.duration`, `crossfade.fade_out` or `crossfade.fade_in`); the time is held within its range (not finite: 3), a bad shape is replaced by the default, bad ends by 0 and 1 |
| Slice markers out of order | Warning; sorted |
| A slice marker at or before `start_time`, or at or after `end_time` | Warning; removed |
| Two slice markers at the same time | Warning; the second is removed |
| A slice marker less than 50 ms (`MIN_SLICE_SECONDS`) after `start_time` or the marker before it, or before `end_time` | Warning; every slice, and so every loop, is at least 50 ms long. The marker moves to make the short slice exactly 50 ms (keeping its play count, so a stutter or vamp stays one); only when the neighbouring slice cannot give the room is the marker removed and the two slices become one, playing as the longer did. Without an `end_time` the last slice meets only the audio engine's loop floor (`MIN_LOOP_MS`) at voice planning |
| More than 254 slice markers (`MAX_SLICE_MARKERS`; the audio engine plays at most 256 slice entries, and a start offset inside a slice splits it) | Warning (`TooManySlices`); the markers after the 254th are removed. An edit, paste or duplicate that would exceed it is refused |
| A patch with no outputs, or more than 128 | Warning; one output added, or the extras removed |
| A patch crosspoint naming cue output 128 or more or device output 64 or more, a device-output entry naming device output 64 or more, or a pair (or device output) listed twice | Warning (`InvalidPatchValue`, naming the patch); those entries removed, the first of a repeat kept. Listed out of order: sorted silently |
| An effect (§5.2) of a kind openLab does not have, `plugin` included | Warning (`Effect`, `Missing`, naming it); kept whole, and it does nothing |
| `effects` that is not an array, an entry that is not an object with a `kind`, an `on` that is not a boolean, or `params` (or a group in it) that is not an object | Warning (`Effect`, `Damaged`); that entry is left out, or that value is its default. The show opens, as long as the file is JSON the reader takes: a number too large for a 64-bit float (`1e400`) refuses it here as anywhere |
| A parameter of an effect outside its range (a number in a Fade cue's `picture_effects`: §5 `fade`), of the wrong type, or not one of its choices | Warning (`Effect`, `Param`, naming it); the nearest value it may have (wrong type: its default) |
| More than 8 effects in one array of a cue, or 4 on an output of a patch | Warning (`Effect`, `TooMany`); the rest removed |
| An effect with no `id` or one that is not a UUID, or two effects of one array with the same | Warning (`Effect`, `Id`); it gets an id of its own, the first of a repeat keeping its. In a Fade cue it is removed, as it names nothing |
| An effect openLab does not have whose `state` is over 256 KiB, or that is over 272 KiB whole | Warning (`Effect`, `TooLarge`); kept as it is. An edit cannot make it longer or bring one in |
| An effect openLab does not have nested more than 16 levels deep | Warning (`Effect`, `TooDeep`); what lies deeper becomes `null` |
| A sound's effect in `picture_effects`, or a picture's in `effects` or on a patch | Warning (`Effect`, `WrongMedium`), one a kind with how many; removed, before the limit of 8 is counted |
| A `fade` tick outside a Fade cue's `picture_effects` | Warning (`Effect`, `Damaged`); removed |
| A `blend_mode` that is not one of §5.2's | Warning (`InvalidValue` `blend_mode`); `normal` |
| An output's `channels` that is not 1 or 2, a pair from the last output there can be, or one that overlaps the pair before it (§4.4) | Warning (`InvalidPatchValue`, `outputs.channels` or `device_outputs.channels`); 1 |
| A patch crosspoint or device output naming a device output this machine's device lacks | Loads unchanged; while the show plays, a `patch_routing_beyond_device` notice says which, and that routing is not heard |
| More Audio cue outputs than its patch has | Warning; kept, but the extra outputs are silent until the patch has them again |
| More than 128 cue outputs or output trims, or more than 64 input levels; a crosspoint naming channel 64 or more or output 128 or more; a gang (an Audio, Video or Fade cue's) naming output 128 or more; Fade levels naming output 128 or more or channel 64 or more (input levels past the 64th included) | Warning; those entries are removed |
| The same crosspoint (input and output) listed twice, or a cue output in more than one gang or twice in one | Warning; the first is kept, the repeats removed |
| A hotkey key name that is empty or has upper-case letters, spaces or control characters | Warning; the key will not fire |
| Migration notices: a pre-v9 `master_db` other than 0 (`GlobalMasterRemoved`), a pre-v3 Fade aimed at a Group (`GroupFadeNowRelative`), a pre-v6 playhead key the user changed (`PlayheadKeysRemoved`), a pre-v7 output delay other than 0 (`OutputDelaysRemoved`) | Warning, once (the Fade one per cue); the migration removes the field or leaves the cue as it is |
| `show_mode` is not a boolean (and not `null`) | Warning (`ShowModeUnreadable`, once, no cue); the workspace opens in Edit Mode |
| A cue hotkey that is one of the workspace's keys (`settings.hotkeys`, transport or selected-cue, e.g. Space = GO) | Warning (`HotkeyUsedByWorkspace`); kept, but the workspace action wins and the key never starts the cue |
| An audition output (`settings.audition`) naming a patch or stage not in the workspace | Warning (`AuditionOutputMissing`, one per row); that row becomes `"none"`, never the show's output |
| OSC rights with Edit or Control but no View | Warning (`OscRightsNeedView`); Edit and Control are cleared |
| An empty, over-long (256 bytes), repeated (the first stays) or 17th and later OSC passcode row | Warning (`OscPasscodeDropped`); the row is removed. Warnings never contain the passcode |
| A custom OSC address (`settings.osc_controls`) that is empty, does not start with `/`, holds a space, a control character or one of `# * , ? [ ] { }`, is over 255 bytes, has an empty part (`//` or a trailing `/`) or more than 8 parts, is an address of the OSC dictionary (or under `/workspace/`), or repeats an earlier action's address (actions in the §4.2 order) | Warning (`OscControlDropped`, naming the action, never the address); that action's address is removed |
| An OSC passcode that is not made of digits only | Warning (`OscPasscodeNotDigits`); kept, since dropping it would change who can connect (a v3 passcode may be any text) |
| A cue name over 1024 bytes, cue notes over 64 KiB, or a Network cue address over 64 KiB (its `text` is cut instead, §5 `network`), more than 1024 arguments or a string argument over 64 KiB | Warning (`TooLarge`, per cue and field); kept as it is, so the show opens; commands refuse such a new value, and undo restores a loaded one |
| A workspace, cue list, patch or network patch name over 1024 characters or with a control character other than a newline, or a network host over 253 bytes or with one, or a network interface name that is empty, over 256 characters or holds a control character | Warning (`InvalidName`, one per kind of field); kept as it is, so the show opens; commands refuse such a new value, and undo restores a loaded one |
| Settings outside their ranges (§4.2), or an auto-number increment that is not greater than 0 | Warning; clamped (an invalid increment becomes 1) |

Valid targets: a Fade cue targets an Audio, Video, Text or Group cue; a Devamp cue targets an Audio cue or a
Playlist group; a Target cue targets a cue that targets a cue, other than a Fade; every other
targeting cue may target any cue except itself. A target may also be the `id` of a cue list or cart of
the workspace (QLab 5 manual p. 134), for every targeting cue but a Devamp and a Target cue; a cue with
that id comes first.

## 4. The workspace

### 4.1 `workspace`

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | Workspace id. Names its recovery and backup files. |
| `name` | string | Display name. |
| `settings` | object | §4.2. |
| `patches` | array of output patches | §4.4. |
| `network_patches` | array of network patches | §4.5. |
| `midi_patches` | array of MIDI patches, optional | §4.10. Absent when the workspace has none. |
| `input_patches` | array of audio input patches, optional | §4.11. Absent when the workspace has none. |
| `routes` | array of output routes, optional | §4.8. Absent when the workspace has none. |
| `stages` | array of stages, optional | §4.7. Absent when the workspace has none. |
| `show_mode` | boolean, optional | `true`: saved in Show Mode and opens in Show Mode. Absent or `false`: Edit Mode. Written only when `true`. It is the mode in force at the last Save, Save As or autosave; changing mode does not mark the workspace unsaved. A value that is neither boolean nor `null` is damage: opens in Edit Mode with a warning (§3), and the next save writes it right. |
| `cue_lists` | array of cue lists | §4.6. Written last so the short sections come first. |

### 4.2 `settings`

Settings that travel with the show (WS-06). Machine-specific settings, such as which audio device a
patch plays through, are stored on each machine, not in the show file (WS-07).

| Field | Type | Meaning |
|---|---|---|
| `min_go_interval` | seconds, 0–10 | GOs closer together than this are ignored (double-GO protection). `0` = off. |
| `panic_duration` | seconds, 0–60 | Fade-out time of Panic. |
| `autosave` | bool | Optional (absent: `true`). Whether a changed workspace is autosaved to its recovery file. How long it waits is an app preference, not stored in the show. |
| `backup_automatically` | bool | Optional (absent: `true`). Whether each autosave of a workspace that has been saved once also leaves a backup in its backups folder. |
| `backup_before_saving` | bool | Optional (absent: `true`). Whether a save first keeps the file it replaces as a backup. |
| `rotate_backups` | bool | Optional (absent: `true`). Whether old backups are thinned by age after one is made: the newest 20 of the last hour stay, then one per clock hour for the day, then one per UTC day. Of backups in one minute only the newest stays whatever this says. Backups are files named `YYYYMMDD-HHMMSS-mmm.openlab` in `<show name> backups` beside the show file; files of other names there are never touched. |
| `active_cues_newest_top` | bool | Optional (absent: `false`). The app's Active Cues list shows the newest active cue first. The engine only stores it. |
| `osc_port` | integer, 1–65535 | Optional (absent: 53000). The port this workspace also listens on for OSC (UDP and TCP). Port 53000 is always open for every workspace; a workspace on another port listens there as well, with any other open workspace on that port. A file with 0 is repaired to 53000 with a warning. |
| `osc_text_port` | integer, 1–65535 | Optional (absent: 53535). The UDP port this workspace also takes plain text lines on, each read as the OSC message it spells. Port 53535 is open for every workspace; a workspace on another port listens there as well, with any other open workspace on that port. Never the same as `osc_port`: a file with 0 or its OSC port is repaired to 53535 (53536 when the OSC port is 53535) with a warning. |
| `osc_access` | object | The OSC passcode table (NET-02; semantics in skill `osc`): `no_passcode` (the rights of a peer that has not connected or connects without a passcode) and `passcodes` (rows). Rights are `{"view": bool, "edit": bool, "control": bool}`; a row is `{"passcode": string, "rights": rights}`. Edit and Control need View. A new workspace: `no_passcode` all false and one random 4-digit passcode with all rights. |
| `output_max_db` | number, -30 to +12 | The loudest level any fader may hold (default +12). A level above it is put at it, whatever sets it (command, paste, file). Lowering it is one undo step that puts every Audio cue level, patch main and output level, and Fade cue level above it at the limit; the cue engine does the same for a level a fade holds on a playing cue. A Fade aimed at a Group holds changes in dB, which are not limited. There is no global master. Edit semantics: skill `edit-commands`. |
| `output_min_db` | number, -180 to -40 | Levels at or below it are silent (`-120`, shown as -inf); default -60. A level at or below it is put at silence, whatever sets it (a file: one warning, `LevelsBelowMinimum`), so the model never holds a level beyond the limits. A minimum below `-120` makes every level from it up to `-120` silence. |
| `hotkeys` | object | The workspace key map (TRG-01, TRG-07). Transport keys `go`, `pause_all`, `resume_all`; selected-cue keys `load_selected`, `pause_resume_selected`, `preview_selected`, `panic_selected`; cue-editing keys `edit_number`, `edit_name`, `edit_notes`, `edit_target`, `edit_pre_wait`, `edit_duration`, `edit_post_wait`, `cycle_continue`, `toggle_flag`, `cycle_target_type` (they act on the cues selected in the app; the engine only keeps them from cue hotkeys); audition keys `audition_go` and `audition_preview` (PB-09). Each is `null` or a hotkey object (§5.1). New workspaces get Space, `[`, `]`, `l`, `p`, `v`, `s`, then `n`, `q`, `o`, `t`, `e`, `d`, `w`, `c`, `f`, Option-`t`, Option-Space, Option-`v`. A file without `cycle_target_type` (saved before it existed) gets Option-`t`. A file without an audition key gets its default, unless a cue hotkey or another key of its map is that chord, which keeps it: the action then gets none. A file older than v9 gets each key the v9 step added (`preview_selected` onward) unless a cue hotkey or another key of its map is that chord, which then keeps it and the action gets none. Panic All (Esc) is outside the map; there is no Next / Previous Cue key. **Reserved** (refused by the edit command): Esc with any modifiers, Up / Down with any modifiers. A cue hotkey equal to any key of the map never starts the cue (`HotkeyUsedByWorkspace`, §3). The loader keeps a reserved or repeated key a hand edit put here; the app binds no reserved key and only the first of a repeated one. |
| `osc_controls` | object | Optional (absent: none). Each workspace action's custom OSC address (Workspace Settings, Controls, OSC), for a device that cannot send the OSC dictionary's own messages: keys `go`, `audition_go`, `preview_selected`, `audition_preview`, `load_selected`, `panic_selected`, `pause_resume_selected`, `playhead_previous`, `playhead_next`, `playhead_previous_sequence`, `playhead_next_sequence`, `panic_all`, `pause_all`, `resume_all`, `reset_all`, in that order; each a string, absent for none. An unknown key is ignored. A message whose address (less any `/workspace/{id}` prefix) is exactly one of them runs that action as its dictionary address does (`docs/osc.md`); the two audition actions have no dictionary address and run as `/go` and `/cue/selected/preview` do, on the audition outputs. Rules (edit command and load alike): 1 to 255 bytes, starts with `/`, no space, control character or `# * , ? [ ] { }`, no empty part, at most 8 parts, not an address of the OSC dictionary nor under `/workspace/`, and no two actions the same. A file that breaks one loses that address with a warning (§3). |
| `audition` | object | Optional (absent: every row at its default; written only when one is not). Where auditioned cues go (PB-09), each row optional: `audio` (the sound of Audio, Mic and Video cues; default `"unchanged"`), `timecode` (LTC, which is sound), `midi` and `network` (default `"none"`): `"unchanged"` (the cue's own patch, the show's output), `"none"` (nowhere; the cue still runs) or `{"patch": id}`, an audio patch for `audio` and `timecode`, a MIDI patch, a network patch. `video` (pictures): `"unchanged"` (the cue's own stage), `"none"`, `"window"` (default: a window for the cue's stage, drawn apart from the show, so a file that crashes there takes nothing of it down) or `{"stage": id}`. `patch_cues` (a Fade or Reset cue aimed at a patch): `"none"` (default: it runs and changes nothing) or `"unchanged"` (it acts on its patch, which cues of the show may play through). Any other value refuses the file. A patch or stage not in the workspace: §3. The device a patch plays on is this machine's, as for any patch. How the engine auditions: `docs/protocol.md`, Transport actions. |
| `auto_number_increment` | number, above 0 up to 1 000 000 | Step between auto-numbered cues. |
| `auto_number_new_cues` | bool | Optional (absent: `true`). Whether `AddCue` with `auto_number` numbers the new cue (QLab 5: Auto-number new cues). A paste and OSC never number. |
| `lock_playhead` | bool | Optional (absent: `true`). The app keeps the selection and the playhead together; off, they move apart. |
| `go_needs_key_up` | bool | Optional (absent: `false`). The app accepts another GO from the GO key only after the key was released. |
| `osc_enabled` | bool | Optional (absent: `true`). Off: every OSC message to this workspace is refused with `denied`. |
| `copy_media_on_add` | bool | Optional (absent: `true`). A file set as a cue's target (a new cue with a file, a replaced file; not a paste) is copied into the show folder's `audio` or `video` folder and the cue pointed at the copy (QLab 5: copy files into the project folder when adding). A show never saved copies nothing. |
| `log_osc_in` | bool | Optional (absent: `false`). The show log records every OSC message the engine receives while any open workspace has it on (QLab 5: the Logs tab's OSC input tick, saved with the workspace). A `/connect` message is recorded without its arguments. |
| `log_osc_out` | bool | Optional (absent: `false`). The show log records each message this workspace's Network cues send (QLab 5: the Logs tab's OSC output tick). |
| `log_midi_in` | bool | Optional (absent: `false`). The show log records each MIDI message that reaches this workspace from an input device (QLab 5: the Logs tab's MIDI input tick). |
| `log_midi_out` | bool | Optional (absent: `false`). The show log records each message this workspace's MIDI cues send. |
| `midi_controls` | object | Optional (absent: off). The workspace's MIDI controls (TRG-02; QLab 5 Workspace Settings, Controls, MIDI): `channel` (1 to 16, or `null`/absent: any) the channel the workspace listens on, also the channel of every cue trigger set to the workspace's; `musical` (bool) voice-message controls on; `controls` (array, absent: none) of `{action, command, byte1, byte2}`: `action` one of the `osc_controls` keys, each at most once; `command` `note_on`, `note_off`, `program_change` or `control_change`; `byte1` and `byte2` a byte match, the string `any`, `n`, `>n` or `<n` with `n` 0 to 127 (`byte2` is not looked at for a program change); `msc` (bool) MIDI Show Control answered; `msc_device_id` (0 to 126) the MSC device ID answered, besides 127, the all-call. Voice controls hear only their channel; MSC ignores channels. Out of range on load (a channel outside 1 to 16 becomes any, a device ID above 126 becomes 126, a byte above 127 becomes 127, a control of another command or a repeated action is dropped): put right with an `InvalidValue` warning (`settings.midi_controls`); an edit with such a value is refused. |
| `new_cues_auto_load` | bool | Optional (absent: `false`). A cue made while it is on (`AddCue`, not a paste or an undo) gets `auto_load`, a group's children too; cues already there keep theirs. |
| `cart_tile_size` | string | Optional (absent: `"medium"`). How large the app draws a cart's tiles at the least: `"small"`, `"medium"` or `"large"` (QLab 5: cart display size, manual p. 137). Any other value refuses the file. The engine only stores it. Changed by `set_workspace_setting` `cart_tile_size`. |
| `cue_list_row_size` | string | Optional (absent: `"medium"`). How large the app draws a cue list's rows: `"small"`, `"medium"` or `"large"` (QLab 5: display size of cue list rows). Any other value refuses the file. The engine only stores it; the app scales rows, text and icons. Changed by `set_workspace_setting` `cue_list_row_size`. |
| `toolbox_order` | array of string | Optional (absent or empty: the default order). The order of the app's Toolbox rows (QLab 5: the Toolbox can be reordered): cue type names as in `kind.type` (`audio`, `go_to`, ...). Each name is 1 to 32 lower-case letters or `_`, none twice, at most 64. A type left out follows the listed ones in the default order, and a name the app does not know is ignored, so a cue type added later still has a row. A load drops a bad name or a repeat and truncates with a warning; `set_workspace_setting` `toolbox_order` refuses them. The engine only stores it; the app draws and acts on it. |
| `open_cue` | cue id or `null` | Optional (absent: `null`). The cue named in the app's open-cue row (QLab 5: the General tab's start-cue row and its number). Kept while `open_cue_on` is off, as QLab keeps the number beside an unticked box. Stored by id, so a new number keeps the link. A cue deleted after it was set stays named until an Undo brings it back. An id no cue has in a loaded file is cleared and `open_cue_on` turned off, with a warning. |
| `open_cue_on` | bool | Optional (absent: `false`). The open-cue row is ticked: the app starts `open_cue` when it opens the workspace, without moving the playhead, unless Control and Option are held while opening. On with no `open_cue` in a loaded file is turned off with a warning. Both are set together by `set_workspace_setting` `open_cue` (`on`, `cue`), which refuses `on` without a cue, and a cue no cue has when it is named anew or ticked; unticking a cue deleted since is allowed. |
| `close_cue` | cue id or `null` | Optional (absent: `null`). The cue named in the close-cue row; rules as `open_cue`. |
| `close_cue_on` | bool | Optional (absent: `false`). The close-cue row is ticked: the app offers to run `close_cue` before it closes the workspace. Rules as `open_cue_on`; set by `set_workspace_setting` `close_cue`. |
| `cue_templates` | object | Optional (absent: none). By cue type name (`audio`, `video`, `text`, `timecode`, `group`, `memo`, `wait`, `fade`, `start`, `stop`, `pause`, `load`, `reset`, `devamp`, `go_to`, `target`, `arm`, `disarm`, `network`), a whole cue (§5.1) of that type that the app starts a new cue of that type from (QLab 5: Workspace Settings, Templates). A type with no entry starts as the app's built-in default. A template has no `number`, no hotkey (`hotkey` null and `hotkey_enabled` false), no children for a `group` and, for an `audio` or `video`, no file or an absolute path (a relative one would name another file in another folder); its `id` is not a cue id and is checked against none (it may equal a cue's or another template's); a cue made from it takes a new one. Cues already made are never changed by one. Set by `set_cue_template` and edited by `set_cue_template_property`, which judge it as a cue of its type is. A loaded one of another type or with children, or with an unknown type name, is dropped with a warning; a number, hotkey or relative file is cleared with one; the rest is repaired as a cue is. |

### 4.3 Media paths

A media path uses **forward slashes** as separators. It is relative to the folder containing the
show file when the media is inside that folder (`"media/thunder.wav"`), otherwise absolute
(`"/Volumes/Show/thunder.wav"`, `"C:/Show/thunder.wav"`, `"//server/share/thunder.wav"`). "Inside" is
literal: the same components byte for byte after NFC, no case folding, no `.` or `..`. A show never
saved holds absolute paths; its first Save As stores the ones literally inside the new folder
relative and leaves every other absolute path as it was. Cues pasted from a show in another folder
have their relative paths read against that folder first.
Windows absolute paths written with backslashes (`C:\Show\a.wav`, `\\server\share\a.wav`) are
converted to forward slashes on load. Any other backslash is kept as part of a file name, because
macOS allows it (`"sfx/Door\\Slam.wav"` in JSON is the file `Door\Slam.wav`).

openLab writes the paths it creates in Unicode NFC (macOS reports names decomposed), but for a file chosen from another computer that only its decomposed name opens; a relative path keeps the form it has, when it is sent back and when the show is saved elsewhere. Storing a path relative is literal: a path whose folders differ from the show folder's only in case or Unicode form stays absolute. The cost is only an absolute path where a relative one would have worked, never a relative path naming another file. Matching two spellings of one file (Relink, telling whether two show paths are one file) ignores NFC/NFD, case and `.`/`..`. A native Windows relative path (`media\a.wav`) becomes forward slashes when created; paths already in a file are read as written. Algorithms: skill `media-files`, `persistence`.

### 4.4 Output patches

A patch is a named set of logical outputs that Audio cues play to. Which device a patch plays on,
and the device output each cue output goes to by default, are configured per machine; the
crosspoints and device-output levels below travel with the show. A new workspace starts with one
two-output patch, "Patch 1" (QLab 5 manual p. 106); a file loads with the patches it has.

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | |
| `name` | string | |
| `master_db` | level | Patch master. |
| `outputs` | array of outputs | 1 to 128 entries (QLab 5's patch range); the patch's channel count is the length. Each is `{"name"?: string, "level_db": level, "mute": bool, "polarity_inverted": bool}`; `name` is what a cue's Levels tab shows under that output (absent or empty: its number), checked like a patch name. |
| `crosspoints` | array of `{"output", "device_output", "db"}` | Optional (absent: none). The routing matrix's crosspoints set in the patch editor: cue output `output` (0-based) to device output `device_output` (0-based device channel, below 64) at `db`. Sorted by output then device output, each pair once. A cue output goes, at 0 dB, to the device output this machine maps it to unless a listed crosspoint names that pair, and to every other listed device output at its level; `-120` means not routed. So a patch with none plays as its mapping says. Entries for cue outputs past the patch's count are kept and silent. |
| `device_outputs` | array of `{"device_output", "level_db": level, "mute": bool, "solo": bool}` | Optional (absent: none); `solo` is optional (absent: false). Level, mute and solo of the patch's device outputs, sorted, each once; one not listed is at 0 dB, unmuted, not soloed. Applies to everything the patch sends to that device output. While any device output of the patch is soloed, the patch's other device outputs are silent (a muted one stays silent soloed). |

An entry of `outputs` or `device_outputs` may also have (AUD-16; everything the patch plays there goes through them):

| Field | Type | Meaning |
|---|---|---|
| `channels` | `1` or `2` | Optional (absent: `1`). `2`: this output and the next go through this one's effects together, as a stereo pair; the next one's own effects are kept and not used. The last output (the patch's last cue output, device output 63) has none to pair with, and an output is in one pair at most. A device output whose neighbour this machine's device lacks plays through them alone. |
| `effects` | effects | Optional (absent: none). §5.2 "Effects", at most 4. |

### 4.5 Network patches

A destination for Network cues. A new workspace starts with one, "Network 1" (`127.0.0.1`, port 53000, UDP); a file loads with the patches it has, none included.

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | |
| `name` | string | |
| `host` | string | Host name or IP address (IPv6 may be in brackets). Not checked when the file loads; a cue that sends to a patch whose host is empty or malformed, or whose port is 0, loads as it is and shows as broken. A host name is looked up when the workspace opens (not stored). |
| `port` | integer 0–65535 | 1–65535 can be sent to. |
| `protocol` | `"udp"` \| `"tcp"` | On TCP every message has a connection of its own; OSC messages are SLIP-framed (OSC 1.1), text and hex go out unframed. |
| `message` | `"osc"` \| `"text"` \| `"hex"` | Optional (absent: `"osc"`). What the patch's cues send: their OSC message, the text typed in them as ASCII, or the bytes it names as hex digits (§5 `network` `text`). Another value refuses the file, as an unknown `protocol` does. |
| `interface` | string | Optional (absent: automatic, the system routes the message). The network interface the patch sends from, by the system's name for it (`en0`, `eth0`; on Windows the adapter's name as Windows shows it, `Ethernet 2`): 1 to 256 characters with no control character. A name that does not fit is kept as it is when the file loads, with a warning (`InvalidName`, field `network_patches.interface`), and commands refuse such a new value. Whether the interface exists on this computer is asked when a message is sent: a send by an interface the computer lacks, or one that is not connected, fails (a warning and a log entry naming it) and is never sent by another; the show goes on. |

### 4.6 Cue lists

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | |
| `name` | string | |
| `number` | string, optional | The list's number, as a cue has one (QLab 5 shows it on a cue list's Basics tab). Absent: none. Free text under a name's limits (§3); at most one list holds a given number. An empty one is read as none without a warning; a repeat loses it (the later list, with `DuplicateListNumber`). A list's number is not in the cues' number space: a cue may have the same one. |
| `cues` | array of cues | Top-level cues in list order. Each list has its own playhead; a cart has none. |
| `cart` | object, optional | Present: the list is a cart (CL-04; QLab 5 manual pp. 136-137): `{"rows": 1 to 15, "columns": 1 to 15}`, a grid of tiles each holding at most one cue, which is started directly (click, key, MIDI, OSC, a Start cue) with no playhead; GO does nothing on it. Every cue of a cart has a `cart_position` on the grid (§5.1), no two the same; a cart holds no Group cue and its cues do not continue. Absent: a cue list. A new cart is 4 by 4. A workspace keeps at least one list that is not a cart. Repairs: §3. |
| `timecode` | object, optional | Following incoming timecode (TRG-04; QLab 5 manual p. 134). Absent: a new list's, and written only when it differs from that. Every key is optional (absent: the default given): `sync` (bool, `false`): the list starts its cues' timecode triggers; `kind` (`"mtc"` or `"ltc"`, `"mtc"`); `format` (`"fps_24"`, `"fps_25"`, `"fps_30_df"` or `"fps_30_nd"`, `"fps_30_nd"`): the labels followed, each also read at its video speed (23.976, 24.975, 29.97); `input_patch` (UUID or `null`, `null`): LTC's audio input patch (§4.11), whose device is read; `channel` (1 to 64, 1): the device channel LTC is read from; `midi_device` (string or `null`, `null`): MTC's MIDI input, by name; `on_start` (`"do_not_start"`, `"recent_minute"`, `"recent_hour"`, `"lookback"` or `"all_earlier"`, `"all_earlier"`); `lookback` (seconds, 0 to 86400, 5): how far `"lookback"` reaches back; `on_stop` (`"pause"`, `"stop"` or `"nothing"`, `"pause"`); `freewheel` (seconds, 0 to 2, 0.25). A list follows only when synced with a source for its kind; an input patch or MIDI device that is not there is kept (the list waits). A channel, `lookback` or `freewheel` out of range is put in it (not a number: the default), and a MIDI device name that cannot be stored (§4.10) is dropped, each with an `InvalidValue` warning (`timecode.channel`, `timecode.lookback`, `timecode.freewheel`, `timecode.midi_device`); an unknown kind, format or choice refuses the file. |
| `settings` | object, optional | The list's or cart's own settings (QLab 5 manual pp. 133-137). Absent: a new list's, and written only when they differ from those. Every key is optional and has the values, limits and meaning of the cue field of the same name (§5.1), except as said here: `notes`, `notes_runs`, `color`, `flagged`; `armed` (`true`): off, neither a trigger nor a `start` starts the list, GO on it still works; `auto_load` (`false`): each GO on the list loads the cue it leaves standing by; `triggers`: start the list itself, a cue list with a GO on it, a cart by loading its cues (the `timecode` one counts the list's own `timecode`; `hotkey_enabled` absent from a `triggers` that is there: `true`); `second_trigger` and `second_trigger_on_release`: act on the list's running cues, `nothing` being another GO; `fade_and_stop_others`: a start of the list that plays something stops the cues of every other list, whatever the `scope`; `duck_others`: from such a start until none of the list's cues is active, the audio cues of every other list (a cart, which only loads, keeps both and does neither). Repairs: §3. |

### 4.7 Stages

A stage is a named raster Video cues are drawn on (VID-01; QLab 5 manual pp. 207, 225-229). Its regions are rectangles of it, each sent to one output route (§4.8) or to none; a route is shown on a display. A stage with no region, or whose regions have no route, still plays its cues, seen only in its monitor window.

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | Two stages with one id refuse the file. |
| `name` | string | |
| `width`, `height` | integer 1–16384 | Pixel size. 0 or a size above 16384 (up to 4294967295) is clamped with a warning (`StageSize`); a negative, fractional or larger number, or null, is a wrong type and refuses the file (§3). |
| `keep_black` | boolean, optional | `true` (the default when absent): once a picture has played on the stage, its display shows black while no cue plays on it, until a panic (QLab's "keep rendering between cues", p. 227); before the first picture after the workspace opens, and after a panic, nothing covers the display. `false`: its window is hidden while nothing plays and the desktop shows. |
| `layer` | integer 0–1000, optional | Stacking order among stages on the same display (QLab 5 manual p. 227): a higher layer is drawn on top; on the same layer the stage whose name sorts first is on top. Default 1. A value from 1001 to 65535 is clamped to 1000 with a warning (`StageLayer`); a negative, fractional or larger number, or null, is a wrong type and refuses the file (§3). |
| `regions` | array of regions, optional | At most 16. Absent when the stage has none. A region's letter (A, B, ...) and colour come from its place in the list. |
| `blend_gamma` | number 0.1–5, optional | The curve of every edge blend of its regions (QLab 5 manual p. 229): a region shows `share^gamma` of the picture across a blend, `share` its part of the overlap (straight ramps at 1). Default 0.8. Out of range is clamped with a warning (`StageBlendGamma`); a string or null is a wrong type and refuses the file (§3). |
| `mask` | media path, optional | A still image whose grey level is how much of the stage shows (white all, black none, colour read as grey, scaled to the stage; QLab 5 manual pp. 227-228), stored as a cue's media path is (§4.3). Absent: none. An empty path, one over 4096 bytes or with control characters is dropped with a warning (`StageMask`). A file that is missing or cannot be read is not a load problem: the stage draws unmasked and the show log says why. |

A region:

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | Unique among every stage's regions; a repeat refuses the file. |
| `route` | output route id, optional | The route (§4.8) the region is drawn on, filling it. Absent: none (drawn nowhere). A route the file lacks becomes none with a warning (`RegionRouteMissing`). |
| `x`, `y` | integer 0–4294967295 | Its top-left corner in stage pixels from the stage's top left. |
| `width`, `height` | integer 1–4294967295 | Its size in stage pixels. The region lies wholly inside its stage; one that does not is shrunk to the stage if larger, then moved inside, with a warning (`RegionBounds`). |
| `warp` | object, optional | How its picture is warped on its route (QLab 5 manual pp. 230-232). Absent: unwarped (filling the route; a warp equal to that is written absent). `columns`, `rows`: mesh splits across and down, each 1, 2, 4, 8, 16 or 32. `points`: `(3 × columns + 1) × (3 × rows + 1)` pairs `[x, y]`, row by row from the top left, each in millionths (0–1000000) of the route's width and height from its top left: the control points of a grid of bicubic Bézier patches, every third each way a corner of a mesh cell (a node), those between the patches' handles (used by a Bézier route; Perspective and Linear routes keep them on straight lines between the nodes). `linked`, optional: indices of points linked to the identical points of other regions on the route (they move together). All warps of a workspace hold at most 40000 points together, and at most 32 regions are warped. Anything else is dropped with a warning (`RegionWarp`, §3). A region's warp stays through a change of its place on the stage, the stage's size or its route. |
| `blend` | object, optional | Its edge blends (VID-09, QLab 5 manual pp. 229-232): `auto` (boolean, default true) takes each side's width from where other regions on a route overlap it; otherwise `top`, `left`, `right`, `bottom` (integers, stage pixels, default 0), each at most the side it runs across, fade that edge to black. Absent: auto with no widths. A width wider than its side is cut to it with a warning (`RegionBlend`); a resize cuts them likewise. |

A stage's resize scales its regions with it. At most 64 stages; a file with more keeps the first 64 with a warning (`TooManyStages`).

### 4.8 Output routes

An output route (QLab 5 manual pp. 232-234) is a raster its regions fill, turned by its rotation and put on a display by its scaling. Which display shows it is chosen per machine (`settings.json`, under the workspace id and route id: the display's id, name and pixel size when it was chosen), not stored in the show file, so a show moves between machines as an audio patch does. A route with no display on this machine still loads; its Video cues play unseen.

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | Two routes with one id refuse the file. |
| `name` | string | |
| `width`, `height` | integer 1–30000 | Pixel size. 0 or above 30000 (up to 4294967295) is clamped with a warning (`RouteSize`); a negative, fractional or larger number, or null, refuses the file. |
| `rotation` | integer, optional | Clockwise quarter turns in degrees: 0 (the default), 90, 180 or 270. Another whole number 0 to 65535 is set to 0 with a warning (`RouteRotation`). |
| `scaling` | `"centre"`, `"fit"`, `"stretch"` or `"fill"`, optional | How the turned route is put on its display: one route pixel per display pixel, centred; as large as fits whole, shape kept; squeezed to the display's shape; covering the display, shape kept. Default `"fill"`. Another string refuses the file. |
| `rear_projection` | boolean, optional | Mirror what the route shows left to right on its display (a picture seen from behind a translucent screen), after the turn. Absent: false; written only when true. |
| `warp` | `"perspective"`, `"linear"` or `"bezier"`, optional | How every region on the route is warped (QLab 5 manual p. 232): each mesh cell in the perspective its corners give; stretched between its corners; or a bicubic Bézier patch of its sixteen points. Absent: `"perspective"` (written only when another). Another string becomes `"perspective"` with a warning (`RouteWarp`). |
| `guide_colour` | `"#rrggbb"`, optional | The colour the route's alignment guides are drawn in (QLab 5 manual p. 233), as picked. A route is given one when it is added (the first of eight defaults no other route has, cycling when all are used) and keeps it whatever happens to the others; absent on load: one is given in list order, with no warning. Anything but `#` and six hex digits refuses the file. Whether the guides show is not stored: a workspace opens with them hidden. |

At most 64 routes; a file with more keeps the first 64 with a warning (`TooManyRoutes`).

### 4.10 MIDI patches

Where MIDI cues send (CT-31). A new workspace starts with one per MIDI output device the engine lists, named after it; a file loads with the patches it has, none included. At most 256: more load with the rest dropped and a warning (`TooManyMidiPatches`); two with one id refuse the file.

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | |
| `name` | string | As a network patch's name. |
| `device` | string or `null` | The MIDI output device by its system name (1 to 255 bytes, no control characters; such a name loads as it is with an `InvalidName` warning, field `midi_patches.device`, and commands refuse it); `null` or absent: none. Matched by name each time the devices are listed: while no device has that name, every MIDI cue on the patch is broken (`midi_device_missing`) and sends nothing, and it plays again once the device returns. A patch with no device breaks its cues (`midi_patch_unset`). |

### 4.11 Audio input patches

What Mic cues read (CT-02, AUD-20; QLab 5 manual p. 107). A new workspace starts with one per audio input device the engine lists, named after it; a file loads with the patches it has, none included. At most 256 (`MAX_INPUT_PATCHES`): more load with the rest dropped and a warning (`TooManyInputPatches`); two with one id refuse the file.

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | |
| `name` | string | As a network patch's name. |
| `device` | object | `{"type": "none"}` none chosen (every Mic cue on the patch is broken); `{"type": "system"}` the system's input device, whichever it is when the input opens; `{"type": "named", "name": ...}` the device by its system name (1 to 255 bytes, no control characters; such a name loads as it is with an `InvalidName` warning, field `input_patches.device`, and commands refuse it). Any other shape refuses the file. Matched by name each time the devices are listed: while no device has that name, its Mic cues are broken (`input_unavailable`) and play again once it returns. The patch's channels are the device's. |

### 4.9 Workspace settings file and patch file

Two small files the app writes beside the show format and reads back (Workspace Settings, Import and Export, and a patch row dragged to a folder). They are JSON, never hold cues or media, and are not a show: the engine never reads them. The app reads them, checks them as set out here, and brings what it accepts into the workspace as the engine's editing commands in one `Transaction` (one undo step), which the engine checks again like any edit.

**Settings file** (`.openlabsettings`). One object:

| Key | Form | Meaning |
|---|---|---|
| `openlab_settings` | integer | File version, `1`. A larger one is refused as from a newer openLab; a missing or non-integer one is not a settings file. |
| `settings` | object | Entries of the show file's `settings` (section 4.2) by their names, any of: the General group (`panic_duration`, `min_go_interval`, `auto_number_increment`, `new_cues_auto_load`, `auto_number_new_cues`, `lock_playhead`, `go_needs_key_up`, `copy_media_on_add`, `cue_list_row_size`, `cart_tile_size`, `autosave`, `backup_automatically`, `backup_before_saving`, `rotate_backups`, `active_cues_newest_top`), `hotkeys` (the Keys group), `osc_controls` (the OSC addresses group), `cue_templates` (the Cue templates group), `output_max_db` and `output_min_db` (the Audio group), `osc_enabled`, `osc_port`, `osc_text_port` and `osc_access` (the OSC group), `audition` (the Audition group; written with every row, the defaults too). A value out of range or of the wrong kind, an unknown key, an unusable hotkey, an invalid passcode row, a port outside 1 to 65535, a plain-text port equal to the OSC port, a custom address of the wrong form (section 4.2) or repeating an earlier action's, an unknown action, and a template that is not a cue of a listed type with an id, no number, no hotkey, no child cues and a file named by an absolute path or none are each left out and named in the warning the Import sheet shows; the rest is kept. Cue ids (`open_cue`, `close_cue`), the log switches, the autosave interval (per machine) and the Toolbox order (not part of the settings QLab 5 exports) are not part of it. Export always writes `hotkeys` whole and `osc_controls` and `cue_templates` even when empty, so an import replaces them. |
| `patches` | array, optional | Output patches as in section 4.4. Part of the Audio group. |
| `network_patches` | array, optional | Network patches as in section 4.5: the Network group. |
| `routes` | array, optional | Output routes as in section 4.8: the Video group, with `stages`. |
| `stages` | array, optional | Stages as in section 4.7, each without its `mask` (a media file; never carried). |
| `route_displays` | object, optional | Route id to `{display, name, width, height, partial?}`: the display each route was shown on on the exporting Mac, as `settings.json` keeps it (section 4.8). Machine-bound; applied as written, so a display this Mac lacks keeps the route shown on nothing, naming it (`display_missing`), never on another display. |
| `patch_mappings` | object, optional | Patch id to `{device, channels, system?}`: where each patch played on the exporting Mac. Machine-bound; applied as written, so a device this Mac lacks leaves the patch unavailable (never another device). |

Limits: the file is at most 2 MiB, at most 256 patches of each kind, 16 passcodes, 64 routes, 64 stages and 16 regions in a stage; a route needs a size 1 to 30000, a rotation of 0, 90, 180 or 270, a scaling and warp kind from section 4.8 and a guide colour `#rrggbb`, and a stage a size 1 to 16384, a layer 0 to 1000 and a blend gamma 0.1 to 5, else it is left out with a warning; a region outside its stage or past the 16th is left out, and a region's route the file lacks is cleared; a display choice needs text of 1 to 512 bytes without control characters and sizes 1 to 16384, else it is not taken; a patch needs an id, a name of at most 1024 scalars and values in range, else it is left out with a warning. A file with none of the groups is refused. What the file does not hold is not changed by an import. An `audition` row that names a patch or stage the workspace does not have after the import becomes `"none"`, with a note. An import updates a patch the workspace already has by its id and adds the others; a patch the file does not name is removed unless a cue uses it (it stays, with a note). The imported key map, passcode table, custom OSC addresses and cue templates replace the workspace's (a type the file has no template for goes back to the built-in default); the OSC and plain-text ports are set, the plain-text one first when the new OSC port is the one it has now. Routes are updated by id, added or removed, then stages likewise (a stage a cue plays on is kept when the file lacks it); a stage's regions become exactly the file's, and the engine's own limits (warp budget, region ids unique in the workspace) refuse the whole import when broken.

**Patch file** (`.openlabpatch`): `{ "openlab_patch": 1, "kind": "audio" | "network" | "route" | "stage", "patch": {...}, "mapping": {...}?, "display": {...}? }`, one patch as in sections 4.4 and 4.5, one route (4.8, with `display`: where it is shown on this Mac) or one stage (4.7, without its mask) (an audio patch with where it plays on this Mac). Dropped on a settings page of its kind it is added as a new patch with a fresh id and a name no other patch of the kind has (a number from 2 is appended when needed); a dropped stage's regions get fresh ids and no route. Same size and range checks as above.

### 4.12 Workspace templates

A template is an ordinary show file with no keys of its own, `<name>.openlab` in the `Templates` folder beside the machine's settings; its name is the file's. openLab writes it in Edit Mode (no `show_mode`), with an `id` of its own and every media reference absolute (section 4.3), so it refers to the files where they are. A new workspace made from it has a fresh `id` and the default name. Which template `new` copies is `default_template` in the per-machine settings, not part of any show file.


## 5. Cues

### 5.1 Fields every cue has

| Field | Type | Meaning |
|---|---|---|
| `id` | UUID | Stable id. Targets, OSC and scripts refer to cues by id, never by number. |
| `number` | string or `null` | Free text, unique within the workspace when set. |
| `name` | string | The name the user typed. Empty means "named after the file": the UI shows `display_name` (the Audio or Video cue's file name with its extension).  Assigning or following a file never writes `name`. |
| `notes` | string | Operator notes. |
| `notes_runs` | array of styled parts | Optional (absent: none, plain notes). Parts of the notes styled apart from the rest (QLab 5 manual p. 127), each a styled part as a Text cue's `runs` (§5, `text`); a `font_size` here is in points at the notes' standard size, and a larger notes field (the masthead, Show Mode) draws every size scaled by the same factor. |
| `color` | colour | The row's highlight. A colour is `"none"`, one of the eight basic `"red"`, `"orange"`, `"yellow"`, `"green"`, `"cyan"`, `"blue"`, `"purple"`, `"magenta"`, or one of the twelve more `"dark_red"`, `"apricot"`, `"olive"`, `"dark_green"`, `"light_blue"`, `"navy"`, `"indigo"`, `"lilac"`, `"plum"`, `"raspberry"`, `"pink"`, `"grey"`. |
| `second_color` | colour | Optional (absent: `"none"`). The colour the row shows once the cue has been started, until Reset All, a reset of the cue (or of a group around it) or the show is opened again; `"none"` = no second colour. Whether it has been started is not saved. |
| `flagged` | bool | Marked for attention. |
| `armed` | bool | A disarmed cue is skipped when triggered but stays visible. |
| `auto_load` | bool | Optional (absent: `false`). The cue is loaded when the cue before it at its level (passing over skipped cues) starts. Semantics: skill `cue-engine`. |
| `skip_if_disarmed` | bool | Optional (absent: `false`). While the cue is disarmed it is passed over as if it were not in the list: GO, continues and groups go to the cue after it and its own continue never fires. No effect on an armed cue. |
| `pre_wait` | seconds | Delay between the cue being triggered and its action starting. |
| `post_wait` | seconds | Delay used by `auto_continue` before the next cue, counted from the start of the action. Ignored otherwise, and on a Wait cue, whose post-wait is its `duration`. |
| `continue_mode` | `"do_not_continue"` \| `"auto_continue"` \| `"auto_follow"` | `auto_continue`: start the next cue `post_wait` after this one's action starts (after its pre-wait). `auto_follow`: start the next cue when this one's action finishes. Directly inside a `timeline` or `playlist` group nothing comes of it; in a `timeline` group the cue is marked for it (`continue_in_timeline`), with no load warning, and plays. Semantics: skill `cue-engine`. |
| `triggers` | object | `hotkey`: `null` or `{"key", "modifiers"}`; `hotkey_enabled` (bool, optional, absent: `true`): whether the hotkey starts the cue; off keeps the key. A cue the app creates stores `false` with no key, as QLab's hotkey box starts unticked: the operator ticks it, then types the key. A cue has no OSC address of its own (OSC starts it by number or id); an `osc` key from an older file is ignored. `midi` (optional; absent: off, note on 60 at any velocity above 0 on the workspace's channel, and written only when it differs from that): `enabled` (bool), `command` (`note_on`, `note_off`, `key_pressure`, `control_change`, `program_change` or `channel_pressure`), `channel` (`"workspace"`, `"any"` or 1 to 16), `byte1` and `byte2` (byte matches as in `settings.midi_controls`; `byte2` is not looked at for a program change or channel pressure). A matching voice message from any MIDI input starts the cue as a `start` would (the playhead does not move), in Show Mode and while it plays (a second start is the cue's second trigger). A note-on trigger's key let go (a note off, or a note on at velocity 0 the trigger does not itself match) is the trigger's release, for `second_trigger_on_release`. Out of range on load (a pitch-bend command becomes note on, a channel outside 1 to 16 becomes the workspace's, a byte above 127 becomes 127): put right with an `InvalidValue` warning (`triggers.midi`); a byte match that is not one of the forms refuses the file. `wall_clock` (optional; absent: off at 00:00:00 every day, and written only when it differs from that): `enabled` (bool), `hours` 0-23, `minutes` 0-59, `seconds` 0-59 (integers, the computer's local time), `days` (list of `sunday` ... `saturday`; absent: all seven; repeats count once), `twelve_hour` (bool, optional, absent: `false`: the time is shown with AM/PM; `hours` is still 0-23). A time out of range or an empty `days` loads with an `InvalidValue` warning (`triggers.wall_clock`), the trigger off, the time put in range and the days set to every day; a value of the wrong type or past what an integer field holds refuses the file. `timecode` (optional; absent: off at 0:00:00:00, and written only when it differs from that; every key optional): `enabled` (bool), `format` (`"timecode"` or `"real_time"`), `hours` 0-23, `minutes` 0-59, `seconds` 0-59, `fraction` (frames, 0-29, for `"timecode"`; hundredths of a second, 0-99, for `"real_time"`). The cue starts when its list's incoming timecode (§4.6) reaches the time: a label at the list's format (frames past the format's last frame of a second read as that last frame, a label drop-frame skips as the next one), or for real time the first frame at or after that many real seconds since 0:00:00:00 (at 29.97 frames a second for drop-frame). A field out of range loads with an `InvalidValue` warning (`triggers.timecode`), the trigger off and the field put in range. |
| `second_trigger` | `"nothing"` \| `"panic"` \| `"stop"` \| `"hard_stop"` \| `"hard_stop_and_restart"` \| `"devamp"` \| `"play_next"` \| `"play_previous"` | What a trigger does while the cue is already active; semantics in skill `cue-engine`. `play_next`/`play_previous` are for Playlist groups only. |
| `second_trigger_on_release` | bool | Releasing the hotkey or MIDI key that triggers the cue counts as a second trigger. |
| `fade_and_stop_others` | object | Optional (absent: off, `peers`, 1 s). `{"enabled": bool, "scope": "peers" \| "list" \| "all", "duration": seconds}`: when the cue's action starts, the other active cues of its level (each with what is inside it), of its list, or of the workspace fade out over `duration` and stop. Kept while off. A bad `duration` is put in range with `InvalidTime`. Semantics: skill `cue-engine`. |
| `cart_position` | object | Optional (absent: none). `{"row", "column"}`, each from 1 (the top left tile is row 1, column 1): the cue's tile in its cart (§4.6). Only a cue of a cart has one, and every cue of a cart has one. Repairs: §3. |
| `duck_others` | object | Optional (absent: off, -12 dB, 1 s). `{"enabled": bool, "db": -120 to +12, "duration": seconds}`: while the cue's action runs (after its pre-wait), every other audio cue of its cue list plays `db` lower (negative) or higher (positive), reached over `duration` and undone over it when the action ends. Kept while off. A `db` outside the range is put in it with `InvalidLevel`, a bad `duration` with `InvalidTime`. Semantics: skill `cue-engine`. |
| `kind` | object | What the cue does: `{"type": …, …}`, §5.3. |

`triggers.hotkey.key` is a lower-case key name (`"a"`, `"space"`, `"f5"`).
`triggers.hotkey.modifiers` is `{"shift", "control", "alt", "command"}`, each a bool (`alt` is
Option on macOS).

### 5.2 Shared value objects

- **Fade spec** `{"duration": seconds, "curve": curve}`. A duration of `0` means no fade.
- **Curve**: `"linear"`, `"equal_power"`, `"s_curve"`, `"logarithmic"`, `"exponential"`.
- **Fade cue curve** `{"audio_domain": domain, "rising": shape, "falling": shape}` (QLab 5 manual pp. 198-199). `audio_domain` is the scale a Fade moves audio levels on: `"slider"` (the amplitude is the fourth power of a position moved by the shape, as a console fader), `"decibel"` (evenly in dB, from the workspace's `output_min_db` up; at or below it is silence) or `"linear"` (evenly in amplitude); it changes nothing else a Fade moves (a picture's values move evenly). A **shape** is `{"type": type, "parameter": number, "points": [{"t", "v"}, …]}`: `type` `"s_curve"` (`(1 − cos πt) / 2`), `"custom"` (QLab 5's smooth curve near the points, not through them: a quadratic B-spline, each point the control of a quadratic Bezier piece from the midpoint with the point before it to the midpoint with the point after it, the first piece starting at the start and the last ending at the end), `"parametric"` (`sin(πt/2)` to the power `parameter`: equal power at 1, the S-curve at 2) or `"linear"` (straight lines through the points); `parameter` from 0.01 to 100 (1 when nothing sets it), read only by `parametric`; `points`, at most 64 (`MAX_CURVE_POINTS`), read only by `custom` and `linear`, each `t` strictly between 0 and 1 and greater than the one before, each `v` 0 to 1. A point is where the curve is drawn in its graph: `t` the time from the fade's start to its end, `v` the height; the rising shape runs from `(0, 0)` to `(1, 1)` and moves a level that goes up, the falling one from `(0, 1)` to `(1, 0)` and moves a level that goes down (the ends are fixed and never listed). Both are kept whatever the type. The level is worked out exactly every 64 samples of the fade and on a straight line between. A value out of range: both shapes become the default (`s_curve`, parameter 1, no points) and the domain is kept, with an `InvalidValue` warning naming `curve`; an edit, add or paste carrying one is refused. A new Fade cue's curve is `{"audio_domain": "slider"}` with both shapes the default.
- **Crosspoint** `{"input": file channel, "output": cue output, "db": level, "mute": bool}`. In a
  Fade cue's levels a crosspoint has no `mute`.
- **Blend mode** (VID-10): how a Video or Text cue's picture blends with what is below it on its stage, one of `"normal"`, `"darken"`, `"multiply"`, `"color_burn"`, `"linear_burn"`, `"lighten"`, `"screen"`, `"color_dodge"`, `"add"`, `"overlay"`, `"soft_light"`, `"hard_light"`, `"vivid_light"`, `"linear_light"`, `"pin_light"`, `"hard_mix"`, `"difference"`, `"exclusion"`, `"subtract"`, `"divide"`, `"hue"`, `"saturation"`, `"color"`, `"luminosity"`. Drawn by the stage host.
- A **target** is a cue id, the id of a cue list or cart, or `null` (not yet chosen; the cue shows as broken until set).
- **Effects** (AUD-16, VID-10): an array of effects in the order they are applied. A sound's (`effects`) are on an Audio, Mic, Video or Fade cue and on an output of a patch (§4.4); a picture's (`picture_effects`) are on a Video, Text or Fade cue. An array holds effects of one of the two. A cue plays through its own sound's, then through those of the patch outputs it goes to: a cue output's before the patch's levels, mutes and crosspoints, a device output's after those and before its own level, mute and solo. A picture's are drawn on its stage. An **effect** is `{"id": UUID, "on": bool, "kind": string, "params": object}`:
  - `id` is unique within its array only. A copy of a cue keeps its effects' ids, so a Fade cue, which names its target's effects by them, finds them in the original and in the copy.
  - `on` false passes it over with its settings kept (absent: true).
  - `kind` `"eq"`, `"compressor"`, `"delay"` or `"reverb"`: one of openLab's own. Its parameters, ranges, units and defaults are the catalogue in `engine/crates/core/src/effects/catalogue.rs`, which the engine also sends to clients (`docs/protocol.md` §2). A dot in a catalogue key is a nested object: `band_1.freq` is `params.band_1.freq`. All are written; one absent is read as its default, and one the kind does not have is ignored.
  - A picture's `kind`s are `"colour"`, `"exposure"`, `"gamma"`, `"tint"`, `"invert"`, `"temperature"`, `"key"`, `"shutter"`, `"blur"`, `"sharpen"`, `"bloom"` and `"shadow"`, from the same catalogue. A choice is stored as its number: `tint` `mode` `0` sepia, `1` the colour (`red`, `green`, `blue`, each 0 to 1); `key` `screen` `0` green, `1` blue; `shutter` `shape` `0` rectangle, `1` ellipse; `blur` `shape` `0` box, `1` disc, `2` Gaussian. Radii, a shadow's `distance` and its `blur` are in the picture's own pixels, before it is cropped and scaled; a Gaussian's radius is its standard deviation. A shadow's `angle` is where it falls: `0` to the right, `90` up.
  - `fade`: in a Fade cue's `picture_effects` only, the keys of the numbers it moves, e.g. `["brightness"]` (absent: none). A choice has no tick.
  - `kind` `"plugin"`: a hosted plug-in, `params` `{"format", "identifier", "name", "state"}`, all text (`state` at most 256 KiB). openLab hosts none yet.
  - Any other `kind`, and `plugin`: an effect this openLab does not have. The whole object, keys unknown to it included, is kept through load, edit and save, and reported (§3).

### 5.3 Cue kinds

**`audio`** — plays a media file. Its duration is not stored; it comes from the file.

| Field | Type | Meaning |
|---|---|---|
| `media` | path or `null` | §4.3. `null` until a file is assigned. |
| `patch` | patch id | Output patch the cue plays to. |
| `start_time` | seconds | Trim in point, from the start of the file. |
| `end_time` | seconds or `null` | Trim out point; `null` = end of file. Must be at least 50 ms after `start_time`. |
| `fade_in`, `fade_out` | fade spec | Fades built into the cue. |
| `fade_shape` | object or `null` | The built-in fades' own shape (QLab 5 manual p. 180): `{"rising": shape, "falling": shape, "lock": bool}`, the shapes as a Fade cue curve's (§5.2) with `type` `"linear"` or `"custom"` only. The fade in follows `rising` and the fade out `falling`, evenly in amplitude, instead of their `curve`s. `lock` true keeps the fades to the trims (the fade in starts at `start_time`, the fade out ends at the end of what plays); false keeps them to the file: the fade in starts at the file's start and the fade out ends at its end, so a trim cuts into them (a cue starting past its fade in has none; one ending before its fade out ends stops part way down it). `null` or absent: the fades follow their `curve`s, kept to the trims. Read when the cue starts: an edit while it plays is heard from its next start, and a seek or a move of the playing cue (to another device, or to its edited slices or end) keeps the shape, lock and fades it started with. A shape out of range (a value a Fade cue curve may not hold, or another `type`): `null`, with an `InvalidValue` warning naming `fade_shape`; an edit, add or paste carrying one is refused. |
| `slices` | array of `{"time", "play_count"}` | Slice markers in increasing time order, seconds from the start of the file, strictly between the trim points, each slice at least 50 ms long. Each marker ends a slice; `play_count` says how that slice plays (below). |
| `last_slice_play_count` | play count | How the slice after the last marker plays (the whole file when there are none). |
| `levels.master_db` | level | Cue master. |
| `levels.outputs` | array of `{"db": level, "mute": bool}` | One per cue output, at most 128. Cue output `i` feeds output `i` of the patch; outputs beyond the patch's are silent but kept. |
| `levels.crosspoints` | array of crosspoints | Routing matrix from file channels to cue outputs. Sparse: a crosspoint not listed is silent. Each input/output pair appears at most once. |
| `levels.gangs` | array of arrays of cue output indices | Outputs in the same set move together when edited. An output is in at most one gang. |
| `levels.input_db` | array of levels | Optional (absent: none). Entry `i` is file channel `i`'s level going into the routing matrix, before its crosspoints; a channel not listed is at 0 dB. At most 64. A Fade cue aimed at this cue moves it with its own `levels.input_db` (§5 `fade`); a Fade of a Group around it never does. |
| `levels.trim_db` | level | Optional (absent: 0). The cue's trim (QLab 5's Trim tab, manual pp. 183-184): applied after the main level and after every Fade cue's change to the levels, so no Fade cue, OSC message or other automation moves it. |
| `levels.output_trim_db` | array of levels | Optional (absent: none). Entry `o` is cue output `o`'s trim, applied after that output's level as `trim_db` is; an output not listed is at 0 dB. At most 128; entries past the patch's outputs are kept, silent, and heard again when the patch has them. |
| `preload` | bool | Decode the whole file into memory when the cue loads. |
| `rate` | number | Optional (absent: `1`). How fast the file plays (AUD-13, QLab 5 manual pp. 179-180), 0.03 to 33: `2` plays it in half the time. Trims, slice markers and fade lengths stay in file seconds; the cue's length is the file time it plays over `rate`; pre- and post-waits are not scaled. An edit while the cue plays is heard and seen at once, from where it is. A file value out of range is clamped (not a number: `1`) with an `InvalidValue` warning naming `rate`; an edit to a value at or below 0 or not a number is refused, one above 0 out of range is held at the nearest end. |
| `preserve_pitch` | bool | Optional (absent: `false`). With a rate other than 1, keep the pitch (time-stretched); `false`: the pitch moves with the rate, as a tape would. An edit while the cue plays is heard at once, as `rate`'s is. |
| `effects` | effects | Optional (absent: none). §5.2 "Effects", at most 8: what the cue's sound goes through, in order, before its levels. |

**Play count** (`play_count`, `last_slice_play_count`): a whole number from 1 to 4294967295 = the slice plays that many times in a row; the number `0` = it loops until devamped or stopped; the string `"skip"` = it is not played, and playback goes from the end of the slice before it straight to the start of the next slice that plays (QLab 5 manual p. 179). The stored `0` is not the 0 a user types for a skipped slice: it is what "until devamped" has always been written as, so a show saved before slices could be skipped means what it meant. Any other value (a negative or fractional number, another string, `null`) is a model error: the file is refused (§3), and an edit carrying it is refused. A cue every slice of which inside its trims is skipped loads and saves as it is and shows broken (`nothing_plays`, docs/protocol.md).

**`fade`** — moves a target's levels: an Audio or Video cue's **to** its values (absolute), each audio cue in a Group **by** them (relative, capped at +12 dB); and a Video target's picture values (`geometry`).

| Field | Type | Meaning |
|---|---|---|
| `target` | target | An Audio, Video or Group cue, or a cue list or cart (fading a group or a list moves each cue with sound in it, at any depth, relative to its own level; never a picture). Where this table says a Group target, a list is one too. |
| `duration` | seconds | |
| `curve` | Fade cue curve | §5.2. Read when the Fade's action starts. |
| `levels.master_db` | level or `null` | `null` = leave the master alone. |
| `levels.output_db` | array of level or `null` | Indexed by cue output; `null` entries are left alone. |
| `levels.crosspoints` | array of `{"input", "output", "db"}` | Listed crosspoints fade to their `db` (by it, for a Group target; a silent crosspoint stays silent); others are left alone. Mutes are never changed by a fade. |
| `levels.gangs` | array of arrays of cue output indices | As an Audio cue's (§5 `audio`): outputs in the same set move together when the Fade's levels are edited; each is faded to its own level. An output is in at most one gang. Absent: none. |
| `levels.input_db` | array of level or `null` | Indexed by the target's file channel, as its `levels.input_db`; `null` entries are left alone. The target's input level fades to it (by it, for `relative`), from where it is when the Fade starts (0 dB when the target does not list it), on `curve` over `duration`; only on the Fade's own Audio or Video target, never on the cues inside a Group (a Group target with nothing else set is `nothing_to_fade`). Each at most 0 dB; at most 64. On load: above 0 dB set to 0 dB, out of range or not a number clamped, each with an `InvalidLevel` warning naming `levels.input_db.db`; entries past the 64th dropped with an `IndexOutOfRange` warning naming `levels.input_db`. A command carrying either is refused. Absent: none set. |
| `stop_target_when_done` | bool | Stop the target when the fade completes. |
| `mode` | `"absolute"` \| `"relative"` | For an Audio or Video target: `absolute` ends the target's levels (and picture values) at the Fade's; `relative` moves each level by the Fade's dB from where it is when the Fade starts (a silent level stays silent), within the workspace limits, and each picture value by `geometry` (below). A Group target always moves by them. Absent: `absolute`. |
| `geometry` | object | A Video target's picture values (VID-05): `fade_opacity` (bool) with `opacity` (0 to 1), `fade_translation` with `translation` (`{x, y}` pixels, -65536 to 65536), `fade_scale` with `scale` (`{x, y}`, -100 to 100) and `scale_locked` (bool, the app edits x and y together), `fade_rotation` with `rotation_type` (`"orientation"`, `"x"`, `"y"` or `"z"`), `orientation` (a unit quaternion `{w, x, y, z}` as a Video cue's) and `rotation` (degrees, -100000 to 100000). Only the ticked (`fade_*` true) values are faded, along `curve` over `duration`: absolute, to the value; relative, opacity and scale times it and position plus it, from where the picture is when the Fade starts, within each range (a value at 0 that is multiplied stays 0). The rotation turns the picture about one fixed axis from where it is: with `orientation` type, the shortest way (never more than 180 degrees) to `orientation` (absolute) or by it after the picture's own turn (relative); with a single axis, `rotation` degrees about that axis in either mode (360 is a full turn). An unticked value is kept. Absent, or a key missing: nothing ticked, the values of an untouched picture (opacity 1, no move, scale 1, locked, no turn, `orientation` type). Out of range: clamped (not finite: that default) with an `InvalidValue` warning naming `geometry.<field>`. A ticked value makes a Fade with no levels set not broken when its target is a Video cue (or not set or missing); aimed at an Audio or Group cue such a Fade is broken (`nothing_to_fade`). |
| `path` | object | A Video target's 2D path (VID-05, QLab 5 manual pp. 243-245): `on` (bool, the Geometry tab's Path mode), `x` and `y` (what each axis moves: `"none"`, `"translation_x"`, `"translation_y"`, `"rotation_x"`, `"rotation_y"`, `"rotation_z"`, `"scale_x"` or `"scale_y"`; another value refuses the file), `points` (`[{x, y}]` in order, start first, in those values' units, at most 1000, each -10000000 to 10000000; a new path has none), `width` and `height` (the canvas's box, a drawing aid, 1 to 10000000), `origin` (`"centre"`, `"top_left"`, `"top_right"`, `"bottom_left"` or `"bottom_right"`, where the canvas draws zero), `merge` (0 to 1), `smooth` (bool) and `loop` (bool). With `on`, the two values move along the path instead of their curve: at an even speed by its length over `duration` (smooth: along a curve through the points), absolute at the points' values, relative at each point added to (translation) or multiplied into (scale) the value when the Fade starts; a rotation is a turn about that stage axis, from upright (absolute) or from the picture's own turn (relative); the same value on both axes, or two turns, follows the path's x alone. With `merge`, the picture first comes from where it is onto the path, on it `merge` of the way through. With `loop`, the Fade has no end: each `duration` it does the whole pass again, merge included, until it is stopped (only on a running Video target with a path it can follow; otherwise it ends after `duration`). Other ticked `geometry` values and its levels fade along `curve` over one `duration`, as without a path. In Path mode a path of fewer than 2 points is broken (`path_too_short`). Absent: off, no points, translation on both axes, 1920 x 1080, centre, no merge, straight, no loop. Over 1000 points: cut; a value or setting out of range: clamped (not finite: 0, or the default); each with an `InvalidValue` warning naming `path.<field>`. |
| `target_type` | `"cue"` \| `"patch"` | What the Fade acts on (CT-10, QLab 5 manual pp. 119-121): `cue` (its `target`, as above) or `patch` (the output patch `target_patch`, with `patch_levels`). Aimed at a patch, `target`, `levels`, `geometry` and `path` are kept but not used, so switching back finds them as they were. Absent: `cue`. Another string loads as `cue` with an `InvalidValue` warning naming `target_type`; a value that is not a string refuses the file. |
| `target_patch` | patch id or `null` | The output patch (§4.4) a patch-aimed Fade moves. Kept when the Fade is aimed at a cue. Aimed at a patch: `null` is broken (`no_target`); a patch the workspace lacks warns `PatchMissing` on load and the cue is broken. Absent: `null`. |
| `rate` | object | Optional (absent: `{"on": false, "to": 1}`). `on` (bool) and `to` (0.03 to 33, clamped on load with an `InvalidValue` warning naming `rate.to`): an Audio target's playback rate moves from the one it plays at to `to` over `duration` along `curve` (QLab 5 manual p. 203), in either `mode`, and holds there until it stops; its pitch follows unless the target keeps its pitch. Ignored for a Group or Text target, and for a Video target for now. A Fade cue with only `rate` set to fade is not broken for having nothing to fade. |
| `patch_levels` | object | The levels a patch-aimed Fade moves the patch's levels to (by, for `relative`), over `duration` along `curve`: `master_db` (level or `null`), `output_db` (array of level or `null`, indexed by patch output, at most 128), `crosspoints` (array of `{"output", "device_output", "db"}` as a patch's, `-120` = not routed) and `device_output_db` (array of level or `null`, indexed by device output, at most 64). `null` entries and unlisted crosspoints are left alone; entries past the patch's size are kept and do nothing. What moves is the patch's live level, never the patch saved in the show: the patch editor shows it moving, the show is not changed, and Reset of the patch, Reset All or reopening the show puts the saved levels back. An edit of a patch level while it is faded takes that level back to the edit. With none set, a patch-aimed Fade is broken (`nothing_to_fade`); its patch's device missing breaks it too. Out of range: clamped, past the length limits: cut, each with an `InvalidValue` warning naming `patch_levels.<field>`. Absent: none set. |
| `effects` | effects | Optional (absent: none). §5.2 "Effects", at most 8. Each entry's `id` is that of an effect of the target; `on` is whether the Fade moves it, and `params` what it moves it to, whatever `mode` is: a number glides there over the Fade's duration on its curve, a switch or a choice is set as the Fade starts. |
| `picture_effects` | effects | Optional (absent: none). As `effects`, for a Video or Text target's picture: each entry names the numbers it moves in `fade` (none while its `on` is false), and `params` what it moves them to; with `mode` `relative`, what it adds to them, an amount below 0 lowering them (QLab 5 manual p. 246). So a number here may be from minus to plus the width of the parameter's range, or anywhere in the range itself, in either `mode`: changing the `mode` changes no number. Where the Fade ends is held within the range when it runs. A Fade cue with only a number of these ticked is not broken for having nothing to fade. |

**`group`** — contains cues.

| Field | Type | Meaning |
|---|---|---|
| `mode` | object | `{"type": "timeline"}`: start all children together (each after its own pre-wait). `{"type": "start_first_and_enter"}`: start the first child and move the playhead into the group. `{"type": "start_first_and_go_to_next"}`: start the first child and move the playhead past the group. `{"type": "playlist", "loop": bool, "shuffle": bool}`: play children one after another. `{"type": "start_random"}`: start one child at random. |
| `crossfade` | object | Optional, written only when it is not the default. How a `playlist` blends its children (QLab 5 manual p. 143), kept while the group has another `mode`. `on` (bool, default `false`); `duration` (seconds, 0 to 86400, default 3); `fade_out` and `fade_in`, each `{"shape", "start", "end"}`: a curve shape as §5.2 "Fade cue curve" (default `s_curve`), and where in `duration` the fade begins and ends, `0 <= start < end <= 1` (default 0 and 1). A key left out is its default. While `on` in `playlist` mode, each child with a sound or a picture rises over `duration` from its start and falls over it before its end, and the next child starts as the fall begins. While `on` in `playlist` mode, a child known to last less than `duration` is broken (docs/protocol.md, `shorter_than_crossfade`). |
| `children` | array of cues | Nested cues, at most 32 levels deep in total. |

**Control cues** — act on another cue.

| Type | Extra fields | Action |
|---|---|---|
| `start` | `target` | Starts the target: a GO on a cue list, a load of a cart's cues. |
| `stop` | `target` | Stops the target at once; of a list, all that runs in it but this cue (`pause` and `reset` likewise). |
| `pause` | `target` | Pauses the target. |
| `load` | `target`, `load_to_time` (seconds, -86400 to 86400) | Loads the target, cued to `load_to_time`: of a list the cue standing by, of a cart its cues. A negative time counts back from the target's end (pre-wait and action); further back than its start, or with no known end, it loads to the start. |
| `reset` | `target`, `target_type`, `target_patch` | Returns the target to its saved state. `target_type` and `target_patch` as a Fade's (CT-15): aimed at a patch, it puts that patch's saved levels back at once (ending a Fade of it where it is) and stops no cue; `null` is broken (`no_target`), a patch the workspace lacks warns `PatchMissing` and is broken. Its patch's device missing does not break it. |
| `devamp` | `target`, `start_next_cue` (bool), `stop_target_when_slice_ends` (bool), `devamp_mode` (`"current_slice"` \| `"looping_cue"`) | Leaves the target's loop at the end of the pass; semantics in skill `cue-engine`. Target must be an Audio cue, a Video cue or a Playlist group. |
| `go_to` | `target` | Moves the playhead to the target; nothing starts. A cue list becomes the one GO acts on, its playhead as it was; a cart: nothing. |
| `arm` | `target` | Arms the target; of a list, its own `settings.armed` (`disarm` likewise). |
| `disarm` | `target` | Disarms the target. |
| `target` | `target`, `new_target` (a target) | Gives the target a temporary target, `new_target`, until the target is reset, Reset All or the show is reopened; never written to the file. `target` must be a cue that acts on a cue, other than a `fade`; `new_target` must have a number and be a cue the target can act on (not the target itself). Otherwise it loads and shows broken (`no_new_target`, `new_target_missing`, `new_target_unnumbered`, `new_target_wrong_kind`, docs/protocol.md). |

**`wait`** — `duration` (seconds). Does nothing for that long.

**`memo`** — no fields. Does nothing; holds notes for the operator.

**`video`** — plays a video file or shows a still image on a stage (CT-03, VID-03; QLab 5
manual p. 209). A video's length is not stored; it comes from the file.

| Field | Type | Meaning |
|---|---|---|
| `media` | path or `null` | §4.3. A video file or a still image. `null` until a file is assigned. |
| `stage` | stage id or `null` | The stage (§4.7) the cue is drawn on. `null` is "none": the cue shows as broken and does not play. |
| `duration` | seconds or `null` | How long a still image shows; `null` = until the cue is stopped. Not used by a video file. Out of range: clamped with `InvalidTime`. |
| `fill_stage` | bool | Geometry (VID-04, QLab 5 manual pp. 212-214): `true` fills the stage in `fill_style`; `false` (custom) draws the picture at its own pixel size placed by the fields below. |
| `fill_style` | `"fit"`, `"fill"` or `"stretch"` | Fit: the whole picture as large as the stage allows, shape kept (the rest shows what is below). Fill: the stage covered, shape kept, the overflow not drawn. Stretch: the stage's shape. |
| `translation` | `{x, y}` pixels | Custom: where the anchor is moved to from the stage's centre, y up. -65536 to 65536. |
| `scale` | `{x, y}` | Custom: times the picture's own size, -100 to 100 (negative mirrors). |
| `scale_locked` | bool | The app edits `scale.x` and `scale.y` together. |
| `orientation` | `{w, x, y, z}` | Custom: how the picture is turned about the anchor, a unit quaternion of a rotation in stage space (x right, y up, z toward the audience; right-handed: a positive turn about z is anticlockwise on the stage, about x tips the top edge toward the audience, about y the right edge away). Seen in perspective from an eye two stage heights in front of the stage's centre; a picture turned so a corner comes within a twentieth of that distance of the eye is not drawn. A file without it may hold `rotation` (degrees anticlockwise on the stage), read as that turn about z; `orientation` wins over it, and saving writes `orientation` only. |
| `crop` | `{top, bottom, left, right}` pixels | Custom: cut off each edge of the picture, 0 to 16384 each. |
| `anchor` | `{x, y}` pixels | Custom: the point scaled and rotated about and moved by, from the picture's centre, y up. -65536 to 65536. |
| `opacity` | 0 to 1 | 1 is opaque; the file's own transparency is kept. |
| `layer` | whole number 0 to 1000 | Stacking among the cues on its stage: higher on top; on one layer the later-started on top. |
| `smooth` | bool | Smooth scaling; `false` is nearest-neighbour (hard pixel edges). |
| `rate`, `preserve_pitch` | as `audio` | Optional (absent: `1`, `false`). The movie's picture and sound play at the rate together; a still has no rate. Stored for a still too. |
| `start_time`, `end_time`, `fade_in`, `fade_out`, `slices`, `last_slice_play_count` | as `audio` | Time and loops (VID-07, QLab 5 manual p. 214), stored, loaded and checked exactly as an Audio cue's fields of the same names (trims, slice markers, play counts). Used by a video file; a still uses only `fade_in` and `fade_out`, its fade-out ending at its `duration` (none when the duration is 0, shown until stopped). The fades are of the picture's opacity: in from the action's start, out to its end (none while it loops for ever). |
| `hold_at_end` | bool | At the last frame the picture stays up and the cue stays active until it is stopped; `false`: the cue ends there and its picture leaves the stage. |
| `patch` | patch id or `null` | Sound (VID-06, QLab 5 manual pp. 211-212): the output patch (§4.4) the movie's audio track plays on. `null` is "none". Used only when the file has an audio track: such a cue with `null`, a patch the workspace lacks or a patch with no device is broken, and a file without sound (or a still) is never broken by it. A patch the workspace lacks warns `PatchMissing` on load, as an Audio cue's. |
| `levels` | as `audio` | The sound's levels and routing (AUD-06), stored, loaded and checked exactly as an Audio cue's `levels` (file channels are those of the chosen audio track). Kept when the file has no sound. |
| `audio_track` | whole number, 0 or more | Which of the file's audio tracks plays, counted from 0 in file order. A number the file does not have plays its first track, with an `audio_track_missing` warning. |
| `clock` | `"video"` or `"audio"` | The clock that paces the cue (QLab 5 manual p. 211): the display's (`video`, a new cue's) or the audio device of its patch (`audio`). Stored for a still too. Any other value is a wrong type and refuses the file (§3). A still is never paced; a movie on `video` whose stage is on no display plays by the audio clock. |
| `effects` | effects | Optional (absent: none). The sound's, as an Audio cue's `effects`. |
| `picture_effects` | effects | Optional (absent: none). §5.2 "Effects", at most 8: what the picture goes through, in order, before crop and geometry. |
| `blend_mode` | blend mode | Optional (absent: `"normal"`). §5.2 "Blend mode". |

A sound key missing from a file is its default (`patch` `null`, `levels` at unity with no outputs or crosspoints, `audio_track` 0, `clock` `"video"`). A geometry key missing from a file is its default (fill stage, fit, no move, scale 1, locked, upright, no crop, anchor at the centre, opacity 1, layer 1000, smooth). Out of range: clamped (not finite: the default) with an `InvalidValue` warning naming the field. A time-and-loops key missing from a file is its default (no trims, no fades or slices, played once, not held); out of range they warn and are repaired as an Audio cue's (§3).

**`text`** — draws styled text on a stage (CT-05; QLab 5 manual pp. 222-224). The stage host draws the text into a picture (one font at one size) that sits on the stage as a Video cue's does and stays until the cue is stopped (a Fade cue's *stop target when done* too); it has no length of its own and no sound.

| Field | Type | Meaning |
|---|---|---|
| `stage` | stage id or `null` | As a Video cue's: `null` is "none" and the cue shows as broken (`no_stage`); a stage the workspace lacks warns `StageMissing` and shows broken (`stage_missing`). |
| geometry fields | as `video` | `fill_stage`, `fill_style`, `translation`, `scale`, `scale_locked`, `orientation`, `crop`, `anchor`, `opacity`, `layer`, `smooth`: stored, loaded and checked exactly as a Video cue's (the picture is the text's, at its own pixel size in custom mode). |
| `text` | string | The words; lines are separated by `\n`. At most 32768 bytes, no NUL. Default `"Text"`. |
| `font` | string | The font's PostScript name, kept as chosen even where this machine has no such font while the workspace is open (the cue then shows broken, `missing_font`, until the font is installed or another is chosen); saving makes a cue whose font this machine lacks take the default font, so a saved file holds a font the saving machine had. 1 to 256 bytes, no control characters. Default `"Helvetica-Bold"`. |
| `font_size` | number | Pixels, 1 to 1000. Default 72. |
| `text_colour` | `"#rrggbb"` | Default `"#ffffff"`. |
| `background` | `"#rrggbb"` or `null` | Behind the text, filling the picture; `null` (default) is clear, so the stage's own black shows through. |
| `align` | `"left"`, `"centre"`, `"justified"` or `"right"` | How the lines sit in the picture's width. Default `"centre"`. |
| `width` | pixels or `null` | The picture's width; lines wrap inside it. `null` (default): as wide as the text. Above zero and at most 10000000; a width past 16384 is kept and shows the cue broken (`invalid_size`). |
| `line_spacing` | number | A multiple of the font's line height, 0.1 to 10. Default 1. |
| `runs` | array of styled parts | Optional (absent: none). Parts of the text styled apart from the rest (one Text cue holds several styles, QLab 5 manual p. 223). Each part is an object: `start` and `length`, counted in UTF-16 code units of `text` (as AppKit counts), and only what differs from the fields above: `font` (PostScript name, limits as `font`), `font_size` (1 to 1000), `bold` and `italic` (made so by the font's own family, for a font with no stored face name such as the system's), `underline`, `colour` and `background` (`"#rrggbb"`, the colour behind those characters). A key left out is the text's own. At most 1024 parts, in order: each starts at or after the end of the one before, is not empty, lies inside the text and starts and ends between characters (never inside a surrogate pair). Alignment, width and line spacing are the cue's alone (all text in one Text cue shares its alignment, p. 223). |
| `picture_effects`, `blend_mode` | as `video` | Optional. |

A key missing from a file is its default. A value out of its limit loads with an `InvalidValue` warning naming the field and a safe stand-in: a number at the end of its range (not finite: its default), a `text` over its limit cut at a character, a colour that is not `#rrggbb` its default (a `background` none), an unknown `align` the default, a `width` that is not above zero automatic. Styled parts (`runs`, and a cue's `notes_runs`) load with one `InvalidValue` warning per text when any is changed: past 1024 the rest are dropped; a part that is empty, styles nothing, reaches past the text, starts or ends inside a character or starts before the one before it ends is dropped; a `font_size` beyond its range is put at its end (not finite: left out), and a `font` or colour that is not valid is left out. Commands refuse every such value, on every path that makes or changes a cue. New words set without their parts (`kind_fields` with `text` and no `runs`, or the `notes` property without `runs`, as an OSC peer's) are plain. A cue is broken (`invalid_size`) when the picture its text makes cannot be a picture a stage plays, judged from its width and its count of lines at the least height a line has (the smallest `font_size` of the text and its parts, times `line_spacing`); a cue is broken (`missing_font`) when the stage host lacks its `font` or any part's; the stage host refuses one it cannot draw at the start (the cue breaks as a picture that fails).

**`timecode`** — sends linear timecode (LTC) as sound on one output of an audio patch (CT-33; QLab 5 manual pp. 378-379), from its start frame up to, not including, its end frame (then it completes) or until it is stopped. It has no levels or fades of its own and a Fade cue cannot target it. The signal is clocked by the patch's device, so it never drifts from it.

| Field | Type | Meaning |
|---|---|---|
| `patch` | patch id | The audio output patch (§4.4) it plays on. A new cue gets the workspace's default patch, as a new Audio cue does. A patch the workspace lacks warns `PatchMissing` on load and the cue is broken. |
| `channel` | integer 0-65535 | The 1-based output of `patch` that carries the timecode. `0` is none chosen (a new cue's value): the cue is broken (`no_channel`). One beyond the patch's outputs is broken too (`channel_missing`). |
| `rate` | string | `"fps_23_976"`, `"fps_24"`, `"fps_24_975"`, `"fps_25"`, `"fps_29_97_df"`, `"fps_29_97_nd"` (a new cue's), `"fps_30_df"` or `"fps_30_nd"`. Labels count 24, 24, 25, 25, 30, 30, 30 and 30 frames a second; 23.976, 24.975 and both 29.97 rates run 1000/1001 slower than their labels. The two drop-frame rates write `;` before the frames and skip labels `00` and `01` of each minute but every tenth. |
| `start_frame` | integer | The frame it starts at: frames since 0:00:00:00 counted at the label rate, the skipped labels of a drop-frame rate not counted (so every index has a label). At most the rate's last frame of 24 hours (23:59:59 and its last frame). A new cue's is `108000` (1:00:00:00 at 29.97 non-drop). |
| `end_frame` | integer or `null` | The frame it stops before, counted as `start_frame`: it is exclusive, the last frame sent is the one before it; `null` runs until stopped. Never before `start_frame`; an end at the start is stored as `null`. A new cue's is `216000` (2:00:00:00). |

Its duration is `(end_frame - start_frame)` over the real frame rate (29.97 non-drop, `108000` to `216000`: 3603.6 s). Setting the cue's duration moves `end_frame` to the start plus that many seconds of frames, rounded to a whole frame; a duration of 0 sets it to `null` (QLab 5 manual p. 379). A changed `rate` keeps the labels the start and end read: each is converted to its label at the old rate and back to an index at the new one, frames past the new rate's last frame of a second becoming that last frame (`:29` is `:24` at 25 fps) and a label a drop-frame rate skips the next one it has (`1:01:00;00` is `1:01:00;02`); a frame the same edit sets is kept as given. A frame beyond the rate's day loads at the last frame, and an `end_frame` before `start_frame` loads as `null`, each with an `InvalidValue` warning naming the field; an edit that puts the end before the start is refused. With no name the cue is named by its start label, e.g. `1:00:00:00`.

**`mic`** — plays live audio from input channels of an audio input patch through an output patch (CT-02, AUD-20; QLab 5 manual pp. 186-188), until stopped or for its duration. Its levels, crosspoints and fades are an Audio cue's (a cue input is one of its input channels, the first one `first_channel`); a Fade cue can target it. It has no file, trims, slices or rate.

| Field | Type | Meaning |
|---|---|---|
| `input_patch` | input patch id or `null` | Where it reads (§4.11). `null` (none chosen) or a patch the workspace lacks: the cue is broken (`no_input_patch`, `input_patch_missing`). |
| `channels` | integer | How many input channels it takes, 1 to 24 (`MAX_MIC_CHANNELS`). A new cue's is `1`. |
| `first_channel` | integer | The first of them (1-based), 1 to 64 (`MAX_INPUT_CHANNEL`). A new cue's is `1`. Channels past the device's inputs break the cue (`input_channels_missing`). |
| `patch` | patch id or `null` | The output patch it plays on, as an Audio cue's `patch`. |
| `duration` | seconds | 0 to the longest time; `0` (a new cue's) runs until stopped, more completes the cue after that long. |
| `levels` | levels | As an Audio cue's `levels`, its inputs the cue's channels. |
| `effects` | effects | Optional (absent: none). As an Audio cue's `effects`. |

Out of range on load (`channels` or `first_channel` outside its range, a negative duration): put in range with an `InvalidValue` warning naming the field; a number past what the integer field holds refuses the file; an edit or paste with one is refused. A Mic cue pasted into a workspace that lacks its input or output patch takes that workspace's first of each; one with none chosen keeps none. Deleting an input patch a Mic cue uses is refused (`input_patch_in_use`) unless the edit says to delete it anyway.

**`midi`** — sends one MIDI message to a MIDI patch's device, or fades a controller, pressure or pitch bend value (CT-31; QLab 5 manual pp. 373-375). Every field below is optional (absent: the default); every message type's fields are kept, so switching the type back finds them again.

| Field | Type | Meaning |
|---|---|---|
| `patch` | MIDI patch id or `null` | Where it sends (§4.10). `null`, or a patch the workspace lacks: the cue is broken (`midi_patch_unset`, `midi_patch_missing`). |
| `message_type` | string | `"voice"` (default), `"msc"` or `"sysex"`. |
| `command` | string | The voice command: `note_on` (default), `note_off`, `key_pressure`, `control_change`, `program_change`, `channel_pressure` or `pitch_bend`. |
| `channel` | integer | 1 to 16 (default 1). |
| `byte1`, `byte2` | integer | 0 to 127 (defaults 60 and 64): note, controller or program number (a channel pressure's pressure), then velocity, value or pressure. |
| `bend` | integer | A pitch bend's value, 0 to 16383 (default 8192, the centre). |
| `fade` | bool | Fade over `duration` (default off): a `control_change`, `key_pressure`, `channel_pressure` or `pitch_bend` moves its value from `byte2` (`byte1` for channel pressure, `bend` for pitch bend) to `fade_to`, sending at most 30 messages a second, a value only when it changed, and the end value last. Pausing holds it; resuming goes on; stopping, Panic or a reset ends it where it is. A fade with no duration sends the end value once. Other commands ignore it. |
| `duration` | seconds | 0 to 24 h (default 0). Also set as the cue's duration. |
| `fade_to` | integer | Where the fade ends: 0 to 127, or 0 to 16383 for a pitch bend (default 0). |
| `fade_curve` | shape | As a Network cue's `fade_curve` (default straight). |
| `msc_format` | integer | The MSC command format, 1 to 127 (default 1, lighting). |
| `msc_command` | string | `go` (default), `stop`, `resume`, `load`, `all_off`, `reset`, `standby_plus`, `standby_minus`, `sequence_plus` or `sequence_minus` (the commands QLab 5 answers). |
| `msc_device_id` | integer | 0 to 127 (127: every device; default 0). |
| `q_number`, `q_list`, `q_path` | string | The MSC cue number, list and path: at most 32 printable ASCII characters each, empty for none. Empty fields at the end are left out; an empty one before a set one is sent empty. `go`, `stop`, `resume`, `load` and `reset` send number, list and path; the standby and sequence commands the list alone; `all_off` nothing. |
| `sysex` | string | The SysEx message without its F0 and F7: hex digit pairs, with or without spaces between bytes, at most 1024 bytes and 8192 characters. Kept as typed: one that is empty, holds other characters, has an odd count of digits (or a byte split by a space) or a byte of 80 or above loads and is accepted by edits, and shows the cue broken (problem `midi_sysex_invalid`, with its reason) so it sends nothing. |

A voice message goes out as its status byte for the channel and its data bytes; an MSC message as `F0 7F <device> 02 <format> <command> <number> 00 <list> 00 <path> F7`; a SysEx as `F0 <bytes> F7`. The cue sends on its start and completes then (with a fade, when the fade ends). A message its device does not take is a `midi_send_failed` notice; the cue completes all the same.

Out of range on load (a channel outside 1 to 16, a byte, bend or `fade_to` beyond its command's range, a duration below 0 or past 24 h, a bad curve, a format outside 1 to 127, a device ID above 127, an MSC field too long or with other characters, a SysEx text over 8192 characters): put in range (a curve becomes straight, an MSC field keeps its first 32 printable characters, the text is cut) with an `InvalidValue` warning naming the field. A command or message type that is not one of the names refuses the file. Edits (a cue property, a paste) with such values are refused.

**`network`** — sends one message: OSC, or on a patch whose `message` (§4.5) is `"text"` or `"hex"` the bytes of `text`, once. An OSC message with a duration goes out again and again or with a value faded from one number to another or two moved along a path (QLab 5 manual pp. 366-369).

| Field | Type | Meaning |
|---|---|---|
| `destination` | network patch id | |
| `address` | string | OSC address, e.g. `"/lx/go"`: starts with `/`, printable ASCII, no spaces, at most 512 bytes. |
| `args` | array | Typed arguments: `{"type": "int", "value": i32}`, `{"type": "float", "value": f32}`, `{"type": "string", "value": string}`, `{"type": "bool", "value": bool}`. |
| `text` | string | Optional (absent: empty). What a text or hex patch sends, as typed. Text: its ASCII bytes, each line break one LF, nothing added at the end. Hex: two digits a byte, either case, blanks and line breaks between bytes or not at all. Empty, a character that is not ASCII (text), a character that is no hex digit, an odd digit (hex) or more than 8192 bytes to send: the cue is broken (`network_text_invalid`) until it is edited, and the text is kept as typed. At most 64 KiB: a longer one is cut on load with a warning (`InvalidValue`, field `message_text`) and refused in an edit. It stands beside `address` and `args`: each is kept while the patch sends the other. |
| `duration` | number | Optional (absent: `0`). Seconds, 0 to 24 h. On a text or hex patch it and the fade's fields are kept and not used: the cue sends once and has no length. `0` sends the message once on GO. Above 0 the cue runs that long (its action, with a countdown) and sends at `fps` from its start, the last message on its end. |
| `fade_type` | string | Optional (absent: `"none"`). `"none"`: with a duration the same message is resent. `"fade_1d"`: each `#v#` in the address and in string arguments is replaced by a value moving from `fade_from` to `fade_to`. `"fade_2d"`: each `#x#` and `#y#` by the x and y of a point moving along `path`. A fade whose message lacks its token (`#v#`; both `#x#` and `#y#`) is broken (`network_message_invalid`) until it is edited, and so is a `"fade_2d"` whose path has fewer than 2 points (`path_too_short`). With no duration a fade sends its end values once. |
| `fps` | integer | Optional (absent: `30`). Messages a second while it runs, 1 to 120. |
| `number_type` | string | Optional (absent: `"floats"`). `"floats"` or `"integers"` (rounded to whole numbers). A string argument that is only the token is sent as a float or int argument; a token inside other text is replaced by the number's digits (a float with six decimals). |
| `fade_from`, `fade_to` | number | Optional (absent: `0`, `1`). The values a 1D fade moves between, at most 1,000,000,000 either way. |
| `fade_curve` | shape | Optional (absent: straight, `{"type": "linear", "parameter": 1, "points": []}`). How a 1D fade's value moves, as a rising shape of a Fade cue curve (§5.2) with `type` `"linear"` or `"custom"` only; its points are shares of the way from `fade_from` to `fade_to`. |
| `path` | object | Optional (absent: no points, 100 x 100, centre, straight, no loop). What a 2D fade follows: `points`, `width`, `height`, `origin`, `smooth` and `loop` as in a Fade cue's `path` (above), the points' x and y being the two values sent, relative to nothing. They move at an even speed by the path's length over `duration`. With `loop` (and a duration) the cue has no end: it goes round again from the path's start each `duration` until it is stopped. |

Out of range on load (a duration below 0 or past 24 h, `fps` outside 1 to 120, a value beyond 1,000,000,000 or not finite, a curve a Fade cue curve may not hold or of another type, a path value beyond a Fade cue path's limits): put in range (a bad curve becomes straight, a path past 1000 points is cut) with an `InvalidValue` (or `InvalidTime` for `duration`) warning naming the field; an edit, add or paste carrying one is refused. The fields are read when the cue starts: an edit while it runs is sent from its next start. A message whose values make it longer than the send limits at their widest (each token as 18 digits) is broken, as any message over them is.
