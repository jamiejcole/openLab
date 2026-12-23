---
name: show-file-format
description: "Load when changing or reviewing what is stored in a .openlab show file: model fields (engine/crates/core model.rs, cue.rs, show_file.rs, validate.rs), load-time validation and warnings, format_version, migration chain, stored media path form (media_path.rs), fixtures in engine/fixtures/show."
---

# Changing the show-file format

The contract is `docs/file-format.md` (conventions, §3 load/validation table, §4 workspace, §5 cues). The Rust model is the source of truth for field types; the doc states the stored shape and load behaviour.

## Same commit, always
1. Model change in `openlab-core` (`model.rs`, `cue.rs`) and loader/validation (`show_file.rs`, `validate.rs`).
2. `docs/file-format.md`: the field table in §4/§5, and a §3 row for every new refuse/warn/repair behaviour. Keep the numbering §4.2, §4.3, §5.1 (source comments cite them).
3. Edit the current-version fixture in place: `engine/fixtures/show/v<N>-example.openlab`, where N is `FORMAT_VERSION` in `show_file.rs`. It must stay loadable with every cue kind and group mode. Tests in `engine/crates/core/tests/show_file.rs`.
4. Keep `FORMAT_VERSION` where it is until v1.0.0 (CLAUDE.md "Contracts"). Add no migration step and no old-version fixture. A new required key also goes into the last existing migration step so older test shows still load.
5. If protocol messages carry the field, also follow skill `wire-protocol`. Swift reads cues and settings in `mac/openLab/Engine/Model.swift`.

## What check-repo parses
- `scripts/check-repo.sh` (check `versions`) reads the line `Status: format version **N**` in `docs/file-format.md` and requires N equal to `FORMAT_VERSION`. Keep that exact form.
- Touching `engine/crates/core/src/show_file*` triggers the mac PR checks (`scripts/paths.sh`).

## Must not break
- `settings.cue_templates` (type tag to cue): load repair drops unknown or mismatched types and templates with children, clears a number, hotkey or relative media with a warning, and repairs the rest like a cue (`Checker::templates`), against its own empty id and number sets: a template id is not a cue id, so one equal to a cue's or another template's is no clash
- MIDI (`midi_patches`, `settings.midi_controls`, `triggers.midi`, the `midi` cue kind; `docs/file-format.md` §4.10 and §5.3): every value out of range is put right with an `InvalidValue` warning naming the field; a SysEx text that does not parse is kept as typed (the cue shows broken); an unknown command or message type name refuses the file. Absent means off or default, so files without MIDI load unchanged. Skill `midi`.
- Timecode (`cue_lists[].timecode`, `triggers.timecode`; `docs/file-format.md` §4.6 and §5.1): both optional with every key defaulted, written only when not the default. `TimecodeSync::repair` clamps the channel, lookback and freewheel and drops a MIDI device name that cannot be stored, one `InvalidValue` warning per field (`timecode.channel` ...); `TimecodeTrigger::repair` turns a trigger with a field out of range off and clamps it (`triggers.timecode`).
  - A trigger's frame field is checked against 30 frames whatever its list's format, so changing a list's format never makes its cues' triggers invalid; at run time `label_frame` holds a frame past the format's last at that last. An unknown enum name refuses the file.
- Effects (AUD-16; core `effects.rs` with `effects/catalogue.rs`; `docs/file-format.md` §5.2, §4.4): `effects` on the `audio`, `mic`, `video` and `fade` kinds, `chain` (`OutputChain`: `channels`, `effects`, flattened) on a patch's outputs and device outputs; written only when there are any.
  - Read leniently: `Effects` never refuses a file. What was no effect or had the wrong type sets its `damaged` mark; `Effects::repair` (run by `Checker::effects`, for commands too) puts right and reports (`IssueKind::Effect`).
  - One catalogue decides parameters, order, ranges and defaults; a new parameter is a line there and in the test that lists them, nothing else in core.
  - A kind openLab lacks, `plugin` included, is kept whole (`Body::Kept`) and reported as `Missing`, which refuses no edit (`IssueKind::is_kept_state`). One over its size limit is kept on load; an edit may not lengthen it. Nesting is cut at `MAX_KEPT_EFFECT_DEPTH` so a cue in the deepest group still saves to a file that opens.
  - A repeated or missing id gets the next free one (core makes no ids); in a Fade the entry is removed.
- Audio inputs (`input_patches`, the `mic` cue kind; `docs/file-format.md` §4.11 and §5.3): an input device is a tagged object (`none`, `system`, `named`); any other shape refuses the file, a name that cannot be stored loads with `InvalidName`, `channels` and `first_channel` out of range are clamped with `InvalidValue`, more than `MAX_INPUT_PATCHES` are dropped with `TooManyInputPatches`. The fuzz seed `fuzz/seeds/mic-out-of-range.openlab` holds each.
- Any input file, however hostile, loads, warns or is refused cleanly: never a panic, hang or unbounded allocation. Size and depth limits (`MAX_SHOW_FILE_BYTES`, parser depth, and the workspace weight `MAX_WORKSPACE_WEIGHT` in `load_show`) apply on every open path including recovery files.
- Carts (`cue_lists[].cart`, `cue.cart_position`, `settings.cart_tile_size`; `docs/file-format.md` §4.2, §4.6, §5.1): all optional and written only when set.
  - `Checker::cart` repairs a cart after its cues are checked: a Group or more than `MAX_CART_CUES` cues opens it as a list (`CartOpenedAsList`, every cue kept, tiles cleared); sizes held at 1 to 15 then grown, rows first, until every cue has a tile (`cart.rows`, `cart.columns`); continue modes cleared (`continue_mode`); a missing, off-grid or repeated tile moved to the first free one (`cart_position`).
  - A tile on a cue of a list, or inside a group, is cleared with a warning.
- Refuse only what makes the show ambiguous; the refuse/warn/repair table is `docs/file-format.md` section 3. Everything else loads with a warning naming the cue, and the cue shows broken where it cannot run. Oversize names and text are kept so the show opens; commands refuse new oversize values.
- A limit or validation applies on every path that creates the data (load, command, paste, import) and is tested on each.
- Unknown keys are ignored; missing required keys are an error (except `settings.hotkeys` keys).
- A slice's play count (`PlayCount`, `cue.rs`) is written as a number of plays, the number `0` for "until devamped" (what it has always been) and the string `"skip"` for a skipped slice; the user's typed 0 (skip) is never the stored 0. Its own `Serialize`/`Deserialize` refuse every other value on every path that carries a cue (load, commands, paste), so no path needs a check of its own.
- Media paths are stored with forward slashes, relative only when literally inside the show folder (byte for byte after NFC). Matching rules and relink are in skills `media-files` and `persistence`.
- Output is deterministic: fixed field order, so saving twice gives identical bytes.
- A Fade or Reset cue's `target_type` is read leniently (`TargetType::Invalid` for an unknown name, never written) and loaded as `cue` with an `InvalidValue` warning (`Validator::target_type`); a Fade's `patch_levels` are clamped and cut to their limits (`Validator::patch_fade_levels`), and its `levels.input_db` to 64 entries of at most 0 dB (`Validator::fade_levels`, so commands refuse the same through `subtree_issues`). A patch-aimed cue whose patch is gone warns `PatchMissing`.
- A Text cue's colours and alignment are read leniently (strings, `TextAlign::Invalid` for an unknown one) and repaired by `TextStyle::repair` with a warning per field, so a hand-edited file opens. `repair` is also what commands are judged by (`subtree_issues`), so add, paste, clipboard paste, kind change and `kind_fields` refuse the same values.
- Styled parts (a Text cue's `runs`, a cue's `notes_runs`; `TextRun`, `video_text::repair_runs`): at most `MAX_TEXT_RUNS` (1024), in order, not overlapping, inside the text on character boundaries. Loading drops a bad part and repairs a bad field (one `InvalidValue` warning `runs` / `notes_runs`); a command carrying a bad part is refused on every path (`kind_fields`, add, paste, the notes property).
- `settings.open_cue` / `close_cue` are optional cue ids and `open_cue_on` / `close_cue_on` optional bools (absent: none, off), so an older file loads with both off. The id is kept while its row is unticked (QLab keeps the number beside an empty box). On load (`Checker::open_close_cues`) an id no cue has is cleared and its row turned off, and a row ticked without a cue is turned off, each with a `StartCueOff` warning in plain words.
  `set_workspace_setting` refuses a tick without a cue and an unknown cue named anew or ticked, but a cue deleted after it was set stays named until the delete is undone (rows Q1150-Q1159 in skill `qlab-behaviour`).
- The workspace settings file and the patch file (docs/file-format.md 4.9) are app-written JSON, not shows: they reuse sections 4.2, 4.4 and 4.5 for their values and are checked by the app (size, version, ranges) before the engine's commands check them again. A new setting in `WorkspaceSettings` is added to the file's groups (`SettingsGroup.settingKeys`, `WorkspaceSettingsFile.swift`) and its range check, or deliberately left out.
