---
name: edit-commands
description: "Load when adding, changing or reviewing an editing Command in openlab-core (command.rs, command_model.rs, command/, History, undo/redo, Transaction, Paste, settings, patches, cue lists, OSC passcodes), a size or name limit, or Command::prepare."
---

# Editing commands

Every change to a workspace is a `Command` (`openlab-core`: `command.rs` with `command/`, `command_model.rs` for everything but the cue tree): cues, workspace settings, output and network patches, cue lists (ED-07). The UI sends them and OSC edits become them. Commands are serde types tagged by `type` and travel in the protocol's `command` message (`docs/protocol.md`).

```rust
let inverse = workspace.apply(command)?;   // Result<Inverse, CommandError>
```

`Inverse` is a `Command`: applying it undoes the original, applying that result redoes it. `History` holds the undo and redo stacks of inverses and is the **only** thing that changes a workspace in the engine (`execute`, `execute_coalescing`, `undo`, `redo`). Undo is unlimited. Call `History::clear` when the workspace changes behind its back. `execute` returns `Ok(true)` if it recorded a change and `Ok(false)` if it changed nothing.

Each step also carries its name (`step_name.rs`, `StepName`: stage, route, region and cue edits (add, remove, move, paste, renumber, rename, other property), named from the command and the workspace before it; a transaction of one command takes its name, one of several properties of one route is `EditRoute`, a transaction of several cue edits with one name keeps it, others none).
Undo and redo move the name with the step, a coalesced gesture keeps its first edit's; `undo_name` / `redo_name` reach clients in `document` (docs/protocol.md).

## Must not break
- **Atomic.** A refused command leaves the workspace exactly as it was. The one exception, `RollbackFailed`, means an inverse is wrong.
- **Exact.** Undo then redo restores ids, order and parent/child structure.
- **Valid.** A command never produces something `repair` would fix, so `save_show` accepts the result and the saved file loads back identical (NFR-03).
- **Limits hold on every path that creates or replaces the data** (add, paste, clipboard paste, kind replacement, batch, rename), each path tested (CLAUDE.md rule; applied in `references/limits.md`).
- **An undo or redo is never refused because a cue is playing**, and is never refused for a value problem (`apply_restoring`).
- **A no-op is not an edit**: no undo step, no revision, no `model_changed`, document stays clean.
- **A hostile client cannot overflow the stack or fill memory through one command**: depth is checked before recursing; memory bounds are refused.
- **No edit makes a workspace too large to send.** The engine applies commands, undo and redo through `History::execute_within` / `step_within` with the doc's `Weight`: one that would take the workspace past `MAX_WORKSPACE_WEIGHT` is refused (`WorkspaceTooLarge`) and rolled back, history untouched (`references/limits.md`).
- **A volume limit can never be exceeded by any command**, fader or peer (see `references/settings-hotkeys-volume.md`).

## Guarantees
- **Valid** means:
  - cue ids unique across the workspace; numbers unique and not empty;
  - nesting at most `MAX_GROUP_DEPTH`, checked before recursing;
  - every time and level finite and in range (the same checks as load).
  A new or changed value must pass what load checks (`validate`/`repair`), including values `repair` would silently normalise (a level below silence), and is refused with the issues listed.
- **Cue-to-cue references are not checked.** A missing target, wrong-kind target, self-target, missing patch and trigger cycles are the broken-cue state: `validate` warns and the cue shows broken. Removing a cue legitimately leaves them, and undo must be able to restore states that contain them. The exception is removing a patch or cue list something still uses (below).
- **A change to what is already there is not an edit.** `SetCueProperty` to the current value, a `MoveCue` in place, `SetCueNumbers` that changes nothing, a setting or patch property set to its current value return an empty `Transaction` as their inverse, which `History` does not record. Values are validated first: an invalid value is refused even if the field "already has" something equal-looking.
- **Undo and redo while cues play.** Performed whatever is playing, as in QLab 5. A step that removes an active cue (or turns it into a cue of the other sort, group or not) stops it as a deliberate `RemoveCue` does; a step that leaves every active cue in place stops nothing. Engine behaviour: skill `cue-engine`.

## Network cue properties
`destination`, `address` and `args` of `CueProperty` apply to Network cues only (`PropertyNotApplicable` otherwise). They undo, redo, coalesce (one gesture key, one slot per property) and batch like other properties.
- `Duration` applies to a Network cue too (`send.duration`). The fade fields (`fade_type`, `fps`, `number_type`, `fade_from`, `fade_to`, `fade_from_y`, `fade_to_y`, `fade_curve`) are `KindFields`, flattened into the kind; a value `NetworkSend::repair` would change on load (fps outside 1 to 120, a value beyond 1e9, a curve not linear or custom) is refused through `subtree_issues` with the field's words, as on every path that makes the cue.
- As in QLab 5, the editor **accepts a malformed message and a destination naming no network patch**: the cue shows broken (`network_message_invalid` / `network_patch_missing`) and never sends.
- Only memory bounds are refused (`InvalidMessage(reason)`, nothing changes): see `references/limits.md`.
- Every path that creates or replaces a Network cue applies the same bounds: `AddCue`, `Paste`, `PasteClipboard` (each new cue at any depth in a pasted group) and `SetCueProperty { Kind }`, from `subtree_issues`, refused as `InvalidCue` (`TooLarge`). Every refusal reaches the client as `command_refused`. Load keeps an over-limit message and warns.

## Commands
Variants are in `command.rs` / `command_model.rs`; only non-obvious rules here.

| Command | Rules |
|---|---|
| `SetCueTemplate { kind, template }` | The per-type template (`settings.cue_templates[kind]`; None resets). The kind is one of `CUE_TYPES`, the cue's type matches, a Group has no children, no number, no hotkey, Audio/Video media empty or absolute. Footprint: settings. `limit_clamps` clamps templates in the same undo step. Two of one kind coalesce. The template's id is not judged against cue ids (nor a new cue's against template ids). Load repair: `Checker::templates` |
| `SetCueTemplateProperty { kind, property }` | Runs the cue's own `set_property` on a one-cue shadow workspace, so a template refuses what a cue refuses. New cues from a template are built by the app (no engine `/new`); paste, duplicate and import copy their source and take none |
| `AddCue { at, cue, auto_number }` | A Group brings its children. With `auto_number` and `auto_number_new_cues` on, the number is `next_auto_number(at)` (see settings reference). With the setting `new_cues_auto_load` on, the cue and its children get `auto_load` (not on undo or redo, which put back what was there; a `Paste` keeps the copied value). |
| `Paste { at, cues }` | One undo step. Ids must be fresh (build with `prepare_paste`). Still accepted on the wire; its media is converted too. |
| `PasteClipboard { at, cues, source_dir? }` | The raw clipboard (cues copied in any workspace). Core's `apply` refuses it (`NotPrepared`); only `Command::prepare` turns it into a `Paste` of `prepare_paste` (one undo step). A clipboard nested deeper than the limit is refused. |
| `source_dir` of `PasteClipboard` | Absolute folder of the show the cues came from (absent for a never-saved show). Relative media paths are read against it and stored for this show by the media-path rule. Missing, relative or same-as-this-show leaves paths as written. |
| `RemoveCue { id }` | Removes the subtree. Its inverse re-adds it at the same place. |
| `MoveCue { id, index }`, `ReparentCue { id, to }` | Reorder among current siblings; reparent into another group or cue list, children with it, never into itself or a descendant. |
| `SetCueProperty { id, property }` | See below. |
| `BatchSet { ids, property }` | One property on several cues, all or none. Not `Kind` or `KindFields`. Applied in place with each cue's old value kept; a refusal writes the old values back, so cost follows the cues named, not the show. |
| `SetCueNumbers { numbers }`, `Renumber { ids, start, increment, prefix, suffix }` | Set, clear or swap numbers; uniqueness is judged on the result. `Renumber` numbers `ids` in cue-list order (a group before its children) whatever order `ids` is in, as prefix+number+suffix (each at most 64 chars), skipping any text a cue outside `ids` has. |
| `Transaction { commands }` | One undo step. If any command is refused none applies and the error names its index. No nesting; the inverse is flat; commands that changed nothing add nothing. Rollback applies the inverses of the commands already applied, newest first, as an undo would (the workspace is not copied, so cost follows the commands). If a rollback step is refused, an inverse is wrong: `RollbackFailed`, the workspace is valid but partly changed, and `History` drops both stacks. |
| `SetWorkspaceSetting`, `AddOscPasscode`, `RemoveOscPasscode`, `SetOscRights` | `references/settings-hotkeys-volume.md` (settings) and below (passcodes). |
| Patch, network patch, cue list commands | Below. |

A run of `AddCue`/`Paste` in a `Transaction` is checked against one index of the show's ids and numbers (`Taken`), collected once and kept up to date by the adds (any other command drops it); an auto number reads only the cues near its place. Adds side by side in one container are held back and spliced in together (`Run`); any other command puts them in first. So a drop of many files costs its size, not its size times the show's.

`Position { list, parent, index }`: `parent` is `None` for the top level. `index` counts the cues already there (after taking out the moved cue, when moving).

**`SetCueProperty`.** `CueProperty` names the simple fields (name, notes, colour, second colour, flagged, armed, auto-load, skip if disarmed, waits, continue mode, triggers (the hotkey and its on/off switch), fade and stop others (its time judged as a pre-wait is), duck or boost others (dB -120 to +12, time as a pre-wait), target, group mode, ...), the whole `Kind` (never to or from Group), or `KindFields`.
- `KindFields` merges the named fields into the kind the cue has **when the command arrives**, so a change another client made to other fields meanwhile is kept. Two clients changing the same field: last write wins. `type`, `children` and `media` cannot be named. Not allowed in `BatchSet`. Undo restores the whole old kind. A fader or matrix drag sends every move with one `coalesce` key; typed values are one-off edits.
- `PostWait` on a Wait cue sets its `duration` (its post-wait is its duration, QLab 5 p. 688), in `BatchSet` too; its inverse is the old duration. History treats it as a field inside the kind when merging.
- Audio `media`: the file alone (`value` a path or `null`; levels, routing, fades, slices untouched). The same for a Video cue's file (its stage and duration untouched).
- Video `stage`: a stage id or `null` ("none"). A stage the workspace lacks is accepted, as a missing patch is: the cue shows broken (`stage_missing`, or `no_stage` for none). A still's `duration` (seconds or `null`, until stopped) goes by `KindFields`; out of range is refused as `InvalidCue` (`InvalidTime`) on every path that makes the cue (add, paste, clipboard paste, kind change).
- Playback rate (AUD-13): an Audio or Video cue's `rate` and `preserve_pitch`, and a Fade's `rate` (`{on, to}`, a partial field (`PARTIAL_KIND_FIELDS`), in `OMITTED_FIELDS` since a file leaves it out at its default; `omitted_kind_field` gives the value each field in `OMITTED_FIELDS` is read with when absent, which a client compares against and sends back) go by `KindFields`.
  - A typed rate (`KindFields`) above 0 is held at 0.03 to 33 by `hold_rate` (core `playback_rate.rs`) after the merge; 0, a negative or no number is then refused as `InvalidCue` by the loader's own check, which also refuses a rate out of range on every path that makes a whole cue (kind, add, paste).
  - A paste of the time properties carries them (the clipboard holds the whole kind).
- Fade and Reset target type (CT-10, CT-15): `target_type` (`cue` or `patch`) and `target_patch` (a Fade also `patch_levels`) go by `KindFields`; a file leaves them out at their defaults, so `merge_kind_fields` lets those names (`OMITTED_FIELDS`) be set on a kind that does not show them yet.
- A Fade's input levels (`levels.input_db`, inside `levels` by `KindFields`) above 0 dB or past the 64th are refused as `InvalidCue` on every path that makes the cue (fields, kind, add, paste), from the loader's `fade_levels` check.
  - The cue target is kept while aimed at a patch. Option-T on several cues is one `Transaction` of these, so one undo; a type the format lacks is refused (`InvalidValue { target_type }`), as patch levels past their limits are.
- Text cue (CT-05): `stage` as a Video cue's; its text and style (`text`, `runs`, `font`, `font_size`, `text_colour`, `background`, `align`, `width`, `line_spacing`) and geometry go by `KindFields`, one field or several in one step. A changed `text` without `runs` drops the styled parts (`merge_kind_fields`), as they were counted in the old words. `CueProperty::Notes { value, runs }` sets notes and their styled parts in one step; notes set without `runs` (OSC) are plain.
  Limits (`video_text.rs`): text 32 KiB without NUL, font 1-256 bytes, size 1-1000, colours `#rrggbb`, width above 0 and at most 10,000,000 (more than 16384 is accepted and shows `invalid_size`), line spacing 0.1-10; refused as `InvalidCue` (`InvalidValue` naming the field) on every path that makes the cue.
- Video geometry (`fill_stage`, `fill_style`, `translation`, `scale`, `scale_locked`, `orientation` (whole, a unit quaternion), `crop`, `anchor`, `opacity`, `layer`, `smooth`) goes by `KindFields`, one top-level field each; `translation`, `scale`, `anchor` and `crop` may name only the parts that change (`merge_kind_fields`; an unknown part is refused as `InvalidValue`).
  - Geometry out of range is refused as `InvalidCue` (`InvalidValue` naming the field) on every path that makes the cue, a wrong type as `InvalidValue`. Ranges: skill `video`, Geometry.
- A Fade cue's picture values (`geometry`: `fade_opacity`/`opacity`, `fade_translation`/`translation`, `fade_scale`/`scale`/`scale_locked`, `fade_rotation`/`rotation_type`/`orientation`/`rotation`) and its `path` (any of its parts alone; `points` whole, at most 1000) go by `KindFields` under `geometry`, which may name only the parts that change, a pair's parts too (the merge goes into nested objects).
  - Out of range is refused as `InvalidCue` (`InvalidValue` naming `geometry.<field>`) on every path that makes the cue, as a Video cue's geometry is.
- A Fade cue's `curve` (audio domain, rising and falling shapes, docs/file-format.md §5.2) goes whole by `KindFields`; the Curve tab sends each step of one point drag with one `coalesce` key (one undo step). Out of range is refused as `InvalidCue` (`InvalidValue` naming `curve`) on every path that makes the cue (edit, add, paste), from the same `FadeCueCurve::repair` check the loader warns with.
- An Audio cue's `fade_shape` (its built-in fades' own shapes, linear or custom, and the lock to the trims; `null` for none, docs/file-format.md §5.3) goes whole by `KindFields`; each step of one drag of a point goes with one `coalesce` key (one undo step).
  - A shape a Fade cue curve may not hold, or another type, is refused as `InvalidCue` (`InvalidValue` naming `fade_shape`) on every path that makes the cue (edit, add, paste), from the same `BuiltInFadeShape::is_valid` check the loader warns with.
- A Target cue's `target` goes by the `Target` property and its `new_target` (a cue id or `null`) by `KindFields`; references are not checked, as for any target (the cue shows broken). `prepare_paste` treats `new_target` as it treats a target: copied with it, it follows to the copy; else kept if the cue exists, cleared if not.
- Wait/Fade `duration` and Load `load_to_time`: seconds, finite, 0 to `MAX_TIME` (24 h; `load_to_time` from `-MAX_TIME`, negative counting back from the target's end); anything else is `InvalidCue` with an `InvalidTime` issue naming the field. A running Wait or Fade takes the new duration (a Fade keeping its rate); a Load cue reads its time when its action starts.

**Passcodes.** `AddOscPasscode { index, passcode, rights }`: `index` 0 to the row count; `passcode` 1 to 32 ASCII digits, not already in the table; `rights {view, edit, control}`, Edit and Control need View; at most 16 rows (`MAX_OSC_PASSCODES`). Undo removes it.
`RemoveOscPasscode` may remove any row, the last too (nobody can then connect with a passcode); undo brings it back at its place with its rights, even a legacy non-digit passcode. `SetOscRights { target, rights }`: `target` is `{type:"no_passcode"}` or `{type:"passcode", passcode}`; the same rights are not an edit. Errors never repeat a passcode. A show file may hold other text (load keeps it with a warning).

**Patches and lists.**
- `AddPatch { index, patch }`: `index` 0 to the count; id unique; values valid (1 to 128 outputs, levels). `MovePatch`: `index` counts patches after taking this one out.
- `RemovePatch { id, even_if_used? }` is refused (the error names a cue) while an Audio cue routes to it. `even_if_used` (default false) exists so the **inverse of an add** can restore exactly: the patch may have been added to mend a cue that already pointed at it, and undo must not be blocked by that cue. A client may send it to remove a patch on purpose and break its cues.
- `SetPatchProperty`: `name`, `master_db`, per-output `output_level` / `output_mute` / `output_polarity` / `output_name` (checked as a patch name), `channel_count` (1 to 128, QLab 5; new outputs 0 dB, unmuted, normal polarity), `outputs` (replaces all). **Shrinking keeps cue routing to the dropped outputs** (silent, with a warning); its inverse is `outputs`, so undo brings the dropped outputs back with their settings. Shrinking also keeps the patch's crosspoints of the dropped outputs (silent).
  - Routing matrix (AUD-07): `crosspoint { output, device_output, value }` (`value` a level, `-120` = not routed even where the machine's mapping sends it; `null` takes the pair out of the list, so the mapping decides again), `crosspoints` (replaces all), `device_output_level` / `device_output_mute` / `device_output_solo { device_output, value }` (a device output back at 0 dB, unmuted and not soloed leaves the list; solo is Q1240), `device_outputs` (replaces all).
  - Indices are 0-based, cue output below 128 and device output below 64, refused (`InvalidValue`) past them, never checked against a device (core knows none). A device output back at 0 dB unmuted leaves the list. Whole lists that are unsorted, repeat a pair or exceed 128 x 64 entries are refused, not repaired.
  - Levels are limited like other patch levels, and narrowing a volume limit clamps them too (`limit_clamps`). A cell's edits coalesce per cell; the patch editor's copy, defaults and Clear Mutes send one `Transaction` of whole-list properties.
- Network patches mirror this (`AddNetworkPatch`, `RemoveNetworkPatch { even_if_used? }`, `MoveNetworkPatch`, `SetNetworkPatchProperty`: `name`, `host`, `port`, `protocol`, `interface` (a name or none, checked by `interface_problem`)). Ports are 1 to 65535 for a new or changed value; load accepts port 0, so an undo, redo or rollback may put one back. Removal is refused while a Network cue uses it.
- MIDI patches mirror them too (`AddMidiPatch`, `RemoveMidiPatch { even_if_used? }`, `MoveMidiPatch`, `SetMidiPatchProperty`: `name`, `device` (a name or none, checked by `midi_device_problem`)), at most 256; removal is refused while a MIDI cue uses it.
- Audio input patches mirror them too (`AddInputPatch` at most `MAX_INPUT_PATCHES`, `RemoveInputPatch { even_if_used? }` refused with `InputPatchInUse` while a Mic cue reads it, `MoveInputPatch`, `SetInputPatchProperty`: `name`, `device` (none, system, or a name checked by `input_device_problem`)).
- A Mic cue's `kind_fields` (`input_patch`, `channels`, `first_channel`, `patch`, `duration`, `levels`) are refused out of range; a pasted Mic cue takes the first input and output patch where the workspace lacks its own.
- The MIDI cue's message, a cue's `triggers.midi` and the workspace setting `midi_controls` are refused out of range by the validation load runs, which names the field (`repair` on `MidiCue`, `repair_trigger`, `repair_controls` in core `midi.rs`; skill `midi`); `log_midi_in` and `log_midi_out` are plain booleans.
- Stages (VID-01): `AddStage { index, stage }` (id unique, at most `MAX_STAGES` 64, size 1-16384, layer 0-1000, name as load checks, its regions checked as an added region is), `RemoveStage { id }`, `MoveStage`, `SetStageProperty`: `name`, `size { width, height, regions? }` (regions scale with the stage; with `regions` they become exactly those, the stage's own ids on routes the workspace has: what the inverse sends, so undo is exact), `keep_black`, `layer`.
- Output routes (VID-01, skill `video`): `AddRoute { index, route, regions? }` (id unique, at most `MAX_ROUTES` 64, size 1-30000, rotation 0/90/180/270, name not empty and as load checks; `regions`: existing regions with no route, sent to it).
  - `RemoveRoute { id }` (never refused: its regions are left with no route, and its inverse is the `AddRoute` that takes them back), `MoveRoute`, `SetRouteProperty`: `name`, `size`, `rotation`, `scaling`, `guide_colour`, `warp_kind` (an unknown kind refused). Two routes may share a name.
  - `guide_colour` (`Option<GuideColour>`, `None`: a default no other route has; `AddRoute` fills one in too) is a view aid (`Command::is_view_aid`): saved with the show (revision, `model_changed`, dirty) but `History` records no step, leaving undo, redo and an open gesture as they were (Q832). Sent inside a `Transaction` it goes with that step. The property tests leave it out of their undo-exactness sequences (core `commands_model.rs` tests it).
  - The per-machine display choice is not part of any command (settings), so undoing a removal brings the route back on its display. Footprint `routes` (`route` upserts and deletes); an add or removal also sends every stage again (their regions changed).
- Regions: `AddRegion { stage, index, region }` (id unique in the workspace, at most `MAX_REGIONS` 16, wholly inside the stage, its route one the workspace has or none), `RemoveRegion { stage, id }`, `SetRegionProperty { stage, id, property }`: `bounds { x, y, width, height }` (wholly inside), `route { value }` (a route the workspace has, or null), `warp { value }`, `mesh_splits { columns, rows }`. Footprint: the stage. Route and region properties coalesce by property like stage ones.
  - Warps (VID-08, skill `video` "Warping"): `Warp::problem` and the workspace's `MAX_WARP_POINTS` are checked on every path that carries a region.
  - Same value is no edit; a refused value changes nothing; renames and other properties coalesce by property.
  - Core never refuses a removal: Video cues aimed at the stage show broken (`stage_missing`) until it is back (undo brings it back with its id). The engine refuses it (`StageInUse`, naming stage and cue) while one of them is loaded, pre-waiting, playing, paused or stopping on it, alone, in a transaction, or as an undo or redo step (skill `video`).
  - The per-machine display choice is not part of the command: it stays in `settings.json`, so undoing a removal brings the stage back on its display. Footprint `stages`; `stage` upserts and deletes.
- Cue lists: `AddCueList`, `RemoveCueList`, `MoveCueList`, `RenameCueList`, `SetCueListNumber`, `RenameWorkspace` (the show title, `name` of the `settings` upsert, not the file; Save As names that). A new list is empty. Removing a list takes its cues with it; its inverse is one `Transaction` (add the list, restore its number with a `SetCueListNumber` that skips the repeat check, paste its cues back), so undo is one step. The only list cannot be removed. Renames are undoable and coalescing.
  - `SetCueListNumber` sets a list's number or none (`null`): not empty, a name's limits, refused when another list has it; undoable, coalescing like a rename.
  - `SetCueListTimecode` sets a list's `TimecodeSync` whole (TRG-04): refused with `InvalidValue` when `TimecodeSync::repair` would change it (a channel, lookback or freewheel out of range, a MIDI device name that cannot be stored), except as an inverse; the same value is no change; undoable, coalescing per list. `RemoveCueList`'s inverse restores non-default settings with it.
    - A cue's `triggers.timecode` rides in the `Triggers` property and is judged by `TimecodeTrigger::repair` through `subtree_issues` (a field out of range refused).
- **In use**: removal of a patch, network patch or cue list that something uses is refused, so a UI cannot orphan cues by accident. A cue already pointing at a missing patch is the usual broken-cue state.
- **Patch edits while audio plays** (insert, remove, move, resize, and their undo/redo) are allowed: mixer slots are keyed by patch id, so a playing voice keeps its routing (skill `engine-control`, patch slots).
- `Footprint` names the cue lists, patches and network patches an edit touched (`Touched`: changed, removed, reordered) and whether settings changed. `model_changes` turns them into `cue_list`, `patch`, `network_patch` and `settings` upserts/deletes. A move, or an edit touching two or more items of a collection, sends every member of the collection at its final index, in index order, which sorts the client's copy.
  An edit that is `is_model_wide()` makes the control loop call `CueEngine::model_changed` (patches decide which cues are broken, lists have playheads), not the cue-scoped `model_changed_cues`. A new command ships with its `Footprint`.

**New Group from selected cues** is no command of its own. The app sends one `Transaction`: `AddCue` (empty group, auto-numbered, where the first selected cue is) and a `ReparentCue` per selected cue into it at index 0, 1, ... in list order (a selected cue inside a selected group goes with its group). One undo step, all or none (a cue that would nest too deep refuses the whole thing).
A cue that is playing, paused or waiting is moved, never stopped or started, and the new group does not count it as its run: skill `cue-engine`, groups.

## Preparing a command
Before applying a client's command the engine calls `Command::prepare(&Workspace, &MediaPaths, new_id)`. Core stays pure: the engine passes the show file's folder (`None` for a never-saved show) and makes the ids. Inside a `Transaction` every command is prepared against the workspace as it is before the transaction.
- **Media paths** in `AddCue`, `Paste`, `PasteClipboard`, `SetCueProperty` and `BatchSet` (a `Kind` that is Audio, or `media`) are stored as `docs/file-format.md` section 4.3 says (rules and why: skill `persistence`). A client sends the absolute path it was given. An empty path is left alone.
- A never-saved show has no folder, so paths stay absolute. Save As rebasing, and when history is kept or cleared: skill `persistence`.

## Helpers
- `next_auto_number(&Workspace, at)`: the new cue is numbered from the numeric cue before it (none = 0) plus the first step that stays below the numeric cue after it (none after = any), repeated while the number is used anywhere; steps, limits and edge cases are row Q611 in skill qlab-behaviour. Plain decimal text (`0.3`, not `0.30000000000000004`); `None` = no number, and `AddCue` then leaves the cue unnumbered.
- `prepare_paste(&Workspace, &[Cue], new_id)`: copies a clipboard for any workspace. Fresh ids from `new_id` (core cannot make ids); targets inside the copied set follow to the copies, others are kept if they exist in the destination and cleared otherwise; numbers already in use are cleared; a missing patch or network destination becomes the destination's first. Fails only if the clipboard is nested deeper than `MAX_GROUP_DEPTH`.
- `prepare_paste` keeps the id of a clipboard cue absent from the destination (and not repeated in the clipboard), with its timecode trigger: it was cut and is gone, so the paste moves it. Any other copy gets a fresh id and its timecode trigger off at 0:00:00:00 (two cues on one frame would start together). Pasting a Cut again then finds the id present and copies; so does a Cut that was Undone. The engine needs no Cut flag; a paste into another show that lacks the id also keeps id and trigger.
  - Each copy's timecode trigger is off at 0:00:00:00, as a new cue's (`a_pasted_copy_has_its_timecode_trigger_off_at_zero`). The apps' Paste Cue Properties is another path: its triggers group carries only the wall-clock trigger, so a cue pasted onto keeps its own timecode trigger.
- Cut is copy + `RemoveCue`; duplicate is `prepare_paste` + `Paste`: wrap in a `Transaction` when they must be one step.

## Adding or changing a command
- Core `apply` plus its inverse; a test for no-op, refusal-leaves-workspace-unchanged, and undo/redo exactness.
- Limit checked on every creating or replacing path (add, paste, clipboard, kind change, batch).
- `Footprint` and `model_changes`; `Command::prepare` if it carries paths or ids.
- Contracts in the same commit (CLAUDE.md "Contracts"): protocol type, fixture in `engine/fixtures/protocol/`, Swift `Codable`, `docs/protocol.md`; stored fields also `docs/file-format.md`.

## References
- `references/limits.md` ("Size limits"): read when adding or changing a name, notes, host, message or table bound, or when a limit refusal or load warning is in question.
- `references/settings-hotkeys-volume.md`: read when touching `SetWorkspaceSetting`, the hotkey map refusal rules or volume limits (PB-11).
- `references/coalescing.md`: read when touching `execute_coalescing`, the merge in `history.rs`, or a client's `coalesce` key.
