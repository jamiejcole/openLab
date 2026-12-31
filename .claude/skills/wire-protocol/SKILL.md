---
name: wire-protocol
description: "Load when adding, removing or changing an engine-UI WebSocket message, request, runtime change, error code or limit (engine/crates/core/src/protocol, engine/fixtures/protocol, mac/openLab/Engine/ClientProtocol.swift, ServerProtocol.swift), or what a collaboration guest may send or see (collab.rs)."
---

# Changing the wire protocol

Behaviour, ordering and limits are in `docs/protocol.md` (read the sections for your message). Fields are defined by the Rust types in `engine/crates/core/src/protocol/` (`client.rs`, `server.rs`, `changes.rs`, `mod.rs`); the doc does not restate them.

## Same commit, always
1. Rust types in `openlab-core` (the source of truth).
2. Golden fixtures in `engine/fixtures/protocol/{client,server}/`: one file per message variant and per nested variant the client must decode. Regenerate: `UPDATE_PROTOCOL_FIXTURES=1 cargo test -p openlab-core --test protocol`. Without the variable the test compares byte for byte and fails on drift; it also fails if a variant has no sample. Review the fixture diff.
3. Swift `Codable` types: `mac/openLab/Engine/ClientProtocol.swift`, `ServerProtocol.swift`. `ProtocolFixtureTests` decodes every fixture and re-encodes client messages.
4. `docs/protocol.md`: behaviour only (ordering, scope, errors, limits). Do not add field tables.
5. Control-loop and server handling, plus a test over a real socket or the control-loop test harness.

## Guests (collaboration)
Core `collab.rs` decides what a guest, another computer that joined the show, may send and is sent; behaviour is in `docs/protocol.md`, "Collaboration"; the engine's side is skill `engine-control`, "Guests". Only an engine started with `--collaboration` shares or joins shows.
- `timing` goes beside the fields of `transport` and `hotkey` on the wire, not in `ClientMessage` (`decode_client_timed`, `encode_client_timed`; Swift `TimedMessage`). A new transport action is late or not by its class: `collab::expires` refuses the overdue `Run` ones but the resets.
- A new client message, request, transport action, `Command` or `CueProperty` gets a class in `collab.rs` (`message_class` and what it calls: exhaustive matches, never a default arm). In doubt `HostOnly`.
  A new `WorkspaceSetting`, patch or stage property is decided the same way (`setting_class`): the show's is Edit; what names a device, port, interface, file or disk habit of the show computer, or says who reaches it, is `HostOnly`; and it goes into the list of `a_guest_may_send_only_what_is_listed_here` (`tests/protocol.rs`). Give one that starts anything `Run`, never `Stop`. The list in `tests/protocol.rs` (`a_guest_may_send_only_what_is_listed_here`) names all a guest may send.
- The undo of a setting is no copy of it: it is judged as an edit made now (`docs/protocol.md`, skill `edit-commands`), so a new setting whose value can clash with another is refused in `set_setting`, never only in an app.
- One that names a file goes through `Files` there, or a guest could make this computer open any path. A `CueKind` that gains a file goes in `media_mut`.
- What a guest may choose from is `show_files` (core `show_files.rs`: the extensions, the caps, `within_limits`, which both engines apply).
- A new server message, `ResultData`, problem, warning or upsert, or a new field of `Snapshot` or `Workspace`, is placed in `collab/view.rs`: sent, sent without its paths and free text, or withheld.
- The joining engine filters what it gets with `guest_message` too and keeps a copy: a new `RuntimeChange` or field of `Snapshot` goes into `net/collab/copy.rs`.
- `admit` returns `new_files`: whoever calls it must check each file's real path (`real_path_inside`), as a link in the show folder can lead out of it.

`shown_times` (and the snapshot's list) holds only display values the engine works out; a change with every optional field absent removes what a client holds for that cue.

`cue_state`'s `crossfade` (`out`) is a mark beside the state, as `tailing` is; a collaboration copy carries it (`net/collab/copy.rs`).

## Version rule
- Error codes are for the client to act on, not to show: the app words each one itself (skill `mac-app`, `FailureText`). `show_file_too_new` is `open`/`open_recovery` of a file from a newer openLab; any other unloadable file is `bad_show_file`.
- Unknown fields are ignored; unknown message types and nested variants are errors, but in the apps.
- An app leaves out only the value it does not know, told once in its log, so that the rows and times beside it do not stand still: `decode_server_known` (`protocol/known.rs`; the Windows app), `Known` in `ServerProtocol.swift`.
  - A list of a new message whose items have a closed enum in them goes there, in both. A cue of an unknown kind keeps its row (Rust: as a memo, or a group with its cues); a problem of one still reads broken.
- Removing, renaming or re-typing a field, or changing its meaning, bumps `PROTOCOL_VERSION` (`protocol/mod.rs`). An added optional field does not.
- Bumping: update the constant and the line `PROTOCOL_VERSION is **N**` in `docs/protocol.md`. `scripts/check-repo.sh` (check `versions`) fails unless that exact line matches the constant, and fails on any `PROTOCOL_VERSION is/stays N` or `(now **N**` with another number. Write "stayed N" for past versions, never "stays N".
- Keep the section numbers (2, 3, 4) and the titles "Transport actions", "Opening and closing workspaces", "Pre-show check", "Show log entries and status", "Snapshot", "Test support": code comments and tests quote them.

## Must not break
- Hostile or oversized frames: checked by byte length before parsing; decode never panics. Add the case to the protocol fuzz body when you add a decoder path.
- `model_changed` for revision N precedes the `result` reporting N; deletes apply before upserts; revisions step by 1.
- A numeric field that can be NaN or infinite on output is sanitised to 0 by the encoder.
- Test-only requests (`docs/protocol.md`, "Test support") never exist in a release build; `mac/scripts/verify-bundle.sh` checks.
- Touching `engine/fixtures/protocol/` or `engine/crates/core/src/protocol` triggers the mac PR checks (`scripts/paths.sh`) and the app's real-engine tests in the `mac-local` gate (`scripts/mac-local-gate.sh`).

The effect catalogue (`EffectCatalogue`, core `effects/catalogue.rs`) goes to each workspace connection in `welcome.effects`: keys, ranges, units and defaults, never words. A new kind or parameter changes the `welcome` fixture and needs a name in both apps.

`set_cue_template` and `set_cue_template_property` are model commands (fixtures `command_set_cue_template*.json`); the template travels in the `settings` upsert as `cue_templates`.

## Related
Skill `engine-ws-server` for server mechanics; `edit-commands` when the change is a model `Command` (commands ride inside the `command` message).
