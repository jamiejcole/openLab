# `SetWorkspaceSetting`: hotkey map and volume limits

`WorkspaceSetting` variants (see `command_model.rs`): `min_go_interval`, `panic_duration`, `autosave`, `backup_automatically`, `backup_before_saving`, `rotate_backups`, `osc_port` (1 to 65535, otherwise `invalid_model`), `osc_text_port` (1 to 65535 and not the workspace's `osc_port`, otherwise `invalid_model`),
`output_max_db` (-30 to +12 dB), `output_min_db` (-180 to -40 dB; levels at or below it are silent), `hotkey { key, value }` (`key` is a `TransportKey`; `value` null = no key), `hotkeys { value }`, `osc_control { action, address }` (a custom OSC address, null clears; see below), `auto_number_increment`, `new_cues_auto_load`, the switches below.
Each carries the whole new value. A limit outside its range is refused.
- `new_cues_auto_load` is a bool: cues made by `AddCue` afterwards auto-load; existing cues keep theirs.
- Auto-number: `next_auto_number(at)`: the new cue is numbered from the numeric cue before it (none = 0) plus the first step that stays below the numeric cue after it (none after = any), repeated while the number is used anywhere; steps, limits and edge cases are row Q611 in skill qlab-behaviour.
- Switches: `auto_number_new_cues`, `lock_playhead`, `go_needs_key_up`, `osc_enabled`, `copy_media_on_add`, `log_osc_in`, `log_osc_out`.
  - `auto_number_new_cues` (default on) gates `AddCue.auto_number`; `Paste` and OSC never number. `lock_playhead` (on) and `go_needs_key_up` (off) are only stored: the app acts on them.
  - `osc_enabled` (on) is read by OSC (skill `osc`). `copy_media_on_add` (on) is read by the engine after each client command (skill `media-files`, copying media).
  - `log_osc_in` and `log_osc_out` (off) decide whether the show log records OSC received and Network cue messages sent (skill `osc`, Show log); the app's Logs page ticks set them.
- `open_cue` / `close_cue` (`on` bool, `cue` a cue id or null; one undo step for both): the open-cue / close-cue row, ticked or not, and the cue it names, kept while unticked. `set_setting` refuses `on` without a cue (`InvalidValue`) and a cue the workspace lacks when it is named anew or ticked (`CueNotFound`), unless it is an undo or redo; unticking a cue deleted since is allowed (it stays named, and an Undo of the delete restores it).
  A load clears an id with no cue and turns its row off, and turns off a row ticked without a cue, each with a `StartCueOff` warning. Only stored: the app acts on them (skill `mac-app`).
- `audition { row }` (PB-09; core `audition.rs`): one row of `settings.audition`, `AuditionRow` (`audio`, `video`, `midi`, `timecode`, `network`, `patch_cues`) with its whole value; each row is its own coalescing slot. A patch or stage the workspace lacks is refused as not found, but on undo or redo.
  - `remove_patch`, `remove_network_patch`, `remove_midi_patch` and `remove_stage` set each row naming what they remove to `none` in the same step (`with_auditions`), so no row ever dangles; the inverse is then a `Transaction` of the add and the rows. Never back to `unchanged`: that is the show's output. Load repairs a dangling row the same way (`silence_missing`, `AuditionOutputMissing`).
  - These removals' `Footprint` has `settings` set, whether or not a row changed (a footprint is read off the command alone).
- `cue_list_row_size` (`small`, `medium` default, `large`; an enum, not a switch) is only stored: the app scales the cue list's rows by it.
- `toolbox_order` (list of cue type names, `[]` default): the app's Toolbox row order, only stored. Names are lower-case `a-z_`, 1-32 long, none twice, at most 64 (`MAX_TOOLBOX_ROWS`, `MAX_TOOLBOX_NAME`); the command refuses a bad list (`InvalidModel`), a load repairs it with a warning. Not a list of every type: the app appends missing types and ignores unknown ones.

## Hotkey map
- The map (`TransportHotkeys`) holds the transport keys, the selected-cue keys and the cue-editing keys (`edit_number` ... `toggle_flag`, TRG-07, and `cycle_target_type`, Option-T by default, which steps a Fade or Reset between a cue and a patch target).
  - The audition keys (`audition_go` Option-Space, `audition_preview` Option-V) come last. A file without one gets its default unless a cue hotkey or another key is that chord (`yield_audition_keys` in `show_file.rs`): a new key must not stop a cue from starting. `load_show` looks at the file's text for this, as serde fills the key in.
  - A current-version file without `cycle_target_type` gets Option-T (serde default). The engine does nothing on an editing key except keep it from starting a cue; the app edits the selected cues. A file older than v9 gets each editing key unless a cue hotkey or another key of its map is that chord.
- `hotkeys { value }` replaces the whole key map (`settings.hotkeys`), for swapping two keys or a Reset, which one key at a time would refuse halfway. **Every key must be present** (`null` for none); an unknown field is refused as `bad_request`, so a client bug cannot silently clear keys it left out.
- A key the edit **changes to a value** is refused (`HotkeyRefused { field, reason }`, as `command_refused`) when it:
  - is reserved: Esc with any modifiers (always panic), Up or Down with any modifiers (`is_reserved_key`);
  - equals another key of the new map;
  - is the hotkey of any cue (the first in workspace order is named; the cue's id when it has no number).
- Keys the edit does not change are not judged, so a clash a hand-edited show was loaded with blocks nothing else. Clearing a key (`null`) is always allowed.
- The other direction stays allowed: a cue hotkey may be set to a key of the map, and then the workspace key wins and the cue warns.
- A key-map key equal to a menu command's key is accepted; the app binds it and warns that the menu command lost its key.
- QLab 5 refuses only Esc and the arrows. The duplicate and cue-clash rules are openLab's own, so the map never silently takes a key from a cue or another action.
- Only issues the edit itself introduces are refused: a warning the show was loaded with (a bad hotkey name) does not block other settings, and a new invalid hotkey name is refused (judged on the new value alone).
- **Undo and redo** (`Workspace::apply_restoring`, crate-internal: only `History` calls it, never with client input) put back a state that existed and are never refused for a value problem, so history cannot get stuck on a load warning.
  - Once somebody else has edited since, a setting is judged as an edit made now, and refused whole if it clashes (`SKILL.md`).
  - The same holds for cue properties (`triggers.hotkey`) and for a cue an undo adds back (the inverse of `RemoveCue`): its values are not judged, only its id, number, place and nesting.
- Cue-side hotkey semantics (what fires): skill `cue-engine`.

## Volume limits (PB-11)
- A level set by any command is put within the limits: above the maximum is set at it; at or below the minimum, or from a minimum below -120 dB up to -120 dB, is silence. A client may send a level and read back the limited one.
- Changing a limit while levels lie outside the new one is expanded by the engine (`Command::prepare`) into a **transaction** that first puts those Audio cue, Fade cue (not aimed at a Group) and patch levels within it: one undo step. A Fade with no target counts as not aimed at a Group, here and on add and paste, so it cannot end up louder.
- The same setting applied without that expansion is refused.
- Result: no fader, Fade or peer can play louder than the maximum, 10 ms after it is lowered (the mixer side: skill `audio-mixer`). The stored range is `docs/file-format.md` section 4.2.

## `osc_control { action, address }`
- Sets or clears one action's custom OSC address (`settings.osc_controls`). Judged before anything else by `check_osc_control` and refused as `command_refused` with `OscAddressRefused { reason }`, whose words the app shows: empty, no leading slash, a space, control character or `# * , ? [ ] { }`, over 255 bytes or 8 parts, an empty part, an address the OSC dictionary answers, or another action's address (named). The action's own current address is not a clash.
- Undo and redo restore without judging, unless somebody else has edited since (as every setting). Load repair drops a bad address with an `osc_control_dropped` warning, in action order, so the first of two equal addresses stays.
