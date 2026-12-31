# Size limits

Rule for all limits: they apply to the **value being set only**. Load keeps an odd value and warns; undo, redo and a transaction's rollback put such a value back; other edits do not re-judge a value already in the cue. An edit may replace an over-limit value with one no longer than it (a longer one is refused). The same bound holds on every path that creates or replaces the data:
`AddCue`, `Paste`, `PasteClipboard` (any depth), `SetCueProperty`, `BatchSet`, and a `Kind` change. A refusal reaches the client as `command_refused`. Constants live in `validate.rs` (`MAX_NAME_SCALARS`, `MAX_CUE_NAME_BYTES`, `MAX_CUE_NOTES_BYTES`) and `network.rs` (`MAX_HOST_BYTES`).

| Field | Limit | Refusal | Load |
|---|---|---|---|
| Name of workspace, cue list, patch, network patch (add commands, renames) | 1024 Unicode scalar values (characters, not bytes, so any script gets the same room); no control character except newline (NUL, tab, CR, escape codes refused); empty allowed | `InvalidValue` | one `InvalidName` warning per field kind: `name`, `cue_lists.name`, `patches.name`, `network_patches.name`, `network_patches.host` |
| Network patch `host` | 253 bytes (DNS limit), no control character. Whether it can be addressed is not checked (a bad host makes a Network cue broken) | `InvalidValue` | `InvalidName` |
| Cue name | 1024 bytes (`MAX_CUE_NAME_BYTES`; 256 characters of any script at 4 bytes each; deliberately not raised with the names above) | `InvalidCue`, `TooLarge { field: "name" }` | `TooLarge` warning |
| Cue notes | 64 KiB (`MAX_CUE_NOTES_BYTES`, the bound on a Network string argument); free text, newlines allowed | `InvalidCue`, `TooLarge { field: "notes" }` | `TooLarge` warning |
| Network cue address | 64 KiB | `InvalidMessage(reason)`; on add/paste/kind change `InvalidCue` (`TooLarge`) | `TooLarge` warning; cue shows broken (`network_message_invalid`) |
| Network cue `text` | 64 KiB (`MAX_NETWORK_TEXT_BYTES`); at most 8192 bytes are sent, more shows broken (`network_text_invalid`) | `InvalidCue` | cut, `InvalidValue` warning (`message_text`) |
| Network cue arguments | 1024 arguments; each string argument 64 KiB; no non-finite float (JSON cannot hold one) | as above | as above |
| Effects (`effects.rs`) | 8 in one list of a cue (a Video cue has two: sound and picture), 4 on an output of a patch; one openLab does not have: `state` of a plug-in 256 KiB, 272 KiB whole, 16 levels deep | `InvalidCue` or `InvalidModel` (`Effect`) | extras removed; a long one kept (`TooLarge`), a deep one cut |
| OSC passcode (via command) | 1 to 32 ASCII digits; at most 16 rows | `InvalidValue(&'static str)` (the table is not changed); a bad index is `IndexOutOfRange` | a show file may hold other text; kept with a warning |
| Network patch port (new or changed value) | 1 to 65535 | `InvalidValue` | port 0 accepted at load |
| Patch outputs / `channel_count` | 1 to 128 (`MAX_CUE_OUTPUTS`) | `channel_count` edit: `InvalidValue`; `AddPatch` or outputs edit with 0 or over 128: `InvalidModel` carrying `PatchChannelCount`; a bad output index: `PatchOutputOutOfRange` | per `docs/file-format.md` |

## Workspace weight (core `weight.rs`)
A snapshot carries the whole workspace in one frame (`MAX_SERVER_FRAME_BYTES`, 32 MiB), so the engine keeps every workspace within `MAX_WORKSPACE_WEIGHT` (the frame less `SNAPSHOT_RESERVE`, 2 MiB, for the document state and the notices about the workspace as a whole).
- Weight: the workspace's compact JSON, plus room for each cue's, patch's and list's runtime entries at their longest.
  A cue's room (`cue_room`) is `WEIGHT_PER_CUE` (640: state, preview, played, playlist mark, group warning, its kind's problems without their text, an Audio cue's lengths, its shown length and Post-Wait), and 2048 more for a Video cue (its lengths with 16 sound tracks, `MAX_AUDIO_TRACKS`, its picture report, its missing-track notice).
  Then `MAX_PROBLEM_TEXT` (256) for each reason or name its kind's problems carry at once (Audio, Video, Network 2; Fade, Timecode, MIDI, Text 1), its media reference again (a problem copies it), and a byte while armed (so arm/disarm, done without an edit, leave the weight as it is).
  A patch has `WEIGHT_PER_PATCH` for its three notices; a list `WEIGHT_PER_LIST` (128). A workspace out of Show Mode has room for the `show_mode` key a save and a snapshot write from the doc's flag, so it weighs the same in Show Mode.
- The room is a bound because text is cut at its source, as JSON with escapes counted (`cut_text`): `WireProblem::from` cuts every reason, device and font name to `MAX_PROBLEM_TEXT`; `WireWarning::notice` / `device_notice` (every notice the engine lists) cut message and device to `MAX_NOTICE_TEXT` (1024).
  Notices about media files and load repairs are at most `MAX_NOTICES_OF_A_KIND` (50) each, then one counting the rest; a movie lists at most 16 tracks. The reserve assumes a machine of up to 16 output devices.
- Core tests (`protocol.rs`) prove it: for each kind of cue in the current fixture, every runtime table at its longest with each problem set the kind can have (every variant, text far past its cut) adds no more to the snapshot than to the weight; a patch's notices likewise; the workspace-wide notices at their count, longest, fit the reserve.
- Each doc keeps an upper bound (`Weight`), counted at install (on the document worker for an open). `execute_within` / `step_within` read the weights of what the footprint touches before and after.
  The bound rises by what each touched cue grew (cues nest, so shrinking is not subtracted) and by the change of the lists' heads, patches, stages, routes and settings, plus 64 bytes an item.
  Only when the bound passes the limit is the whole workspace counted (cost stops at the limit), and only if that is over too is the edit refused: `WorkspaceTooLarge`, rolled back with `apply_restoring`, nothing recorded (an undo or redo stays on its stack).
- An edit that grows nothing (a delete, a move, a shorter value) is never refused, so a workspace that is over can be made smaller. The re-spelling after a Save As into another folder, worked out again on the control thread when an edit came between, goes through `apply_within` (refused as an edit is: the references stay, an error log says why) and re-counts the whole workspace.
- Load: `load_show` refuses a file over it (`LoadError::TooLargeForApp`, `bad_show_file`), so every open path (open, restore, open-recovery) is covered; QLab import checks it too. A save's load-back check is `load_show`, the weight too, so no save writes a file its open refuses: a Save As whose re-spelled references would pass the limit fails and writes nothing.
- A property test checks that the bound never falls below the exact weight over random commands, undos and redos.

Why:
- Newlines in names are allowed as in QLab 5. The 1024 scalar limit for names is our choice (QLab sets none we know of).
- The Network message bounds sit far above the send limits (512-byte address, 32 arguments, 4096 bytes per string, 8192 per message; `network::check_message`, skill `osc`), so normal typing is never refused. They only stop a hostile client filling the document through one command. Anything between the send limit and the bound is accepted and the cue shows broken.
- A malformed message or an unknown destination is never refused by the editor (QLab accepts it); the cue shows broken.
