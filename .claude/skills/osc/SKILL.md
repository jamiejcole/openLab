---
name: osc
description: "Load when changing or reviewing OSC input or output: engine/crates/engine/src/osc/, net/osc.rs, net/osc_mirror.rs, addresses, patterns, replies, /connect passcodes and rights, updates, listener limits, Network cue sending (control/netout/, OSC override)."
---

# OSC (NET-01, NET-02, NET-05, TRG-03, DOC-02, CT-30, PB-10)

The address space follows QLab 5's OSC dictionary so existing remotes work. Anything not listed here is not implemented. Socket-free layer: `engine/crates/engine/src/osc/` (decode, dispatch, patterns, sessions, replies). Listeners and update messages: `net/osc.rs`, `net/osc_mirror.rs`. If port 53000 is taken the engine logs a warning and runs without OSC (the WebSocket server starts normally).

## Must not break
- The control thread is never waited for or blocked by OSC. One OSC task owns all OSC state; sockets only pass bytes through bounded queues.
- OSC adds no engine behaviour: each accepted message becomes the same `command`/`transport` input a UI client sends (`docs/protocol.md`).
- Group lengths and a playlist child's time to the next are the engine's `shown_times`, mirrored; the copy never works one out. A group takes no duration write (`docs/osc.md`).
- Everything is bounded (datagrams, frames, matches, matching work, replies, inputs, peers, connections, per-IP bytes). Hostile or malformed input is dropped and counted, never reaches the engine, never panics or hangs. A limit applies on every path that creates the data.
- We must never become a reflection amplifier: a spoofable UDP source is held to a per-IP byte budget (see `listener-limits`).
- Rights are judged on address and argument count before any cue lookup, so a refusal reveals nothing about which cues exist.
- A GO is taken however many queries wait: an answer that takes long to build is built only when no input waits (see `listener-limits`).
- A GO must not fire the wrong show: a workspace name shared by two open docs is refused, never guessed.
- A wrong `/connect` never disconnects a connected peer or lowers its rights.
- Identical messages within the duplicate window (the machine's `duplicate_osc_ms` preference, 0 to 1000 ms, default 100) from one peer are dropped, `/go` included (a double-tapped GO fires once).
- Stale input is dropped, not replayed: input held more than `max_input_age` (2 s) is discarded so a GO mash during startup is not replayed. A stop, hard stop, panic or reset is never what a full queue or its age drops, and has room of its own past `max_inflight` (see `listener-limits`).
- OSC answers from its own copy of each doc; it never asks the control thread a question per message.
- A Network cue is never broken for an unresolved host name or an unreachable destination (see `network-cue` reference).

## Transport
- UDP and TCP on port **53000** for every workspace, IPv4, all interfaces (as QLab; set a passcode on a network you do not control). A workspace whose `osc_port` setting is another port also listens there: `OscServer` (`net/osc.rs`) runs one more listener per such port (`OwnPort::Osc`; an actor filtered to the workspaces that set it, `only_workspaces`, with its own tap in `TapSet`), kept in step by `sync_workspaces` from the control tick and from `osc_state`.
  Workspaces that set the same port share its listener and each acts on an un-prefixed message (QLab manual p. 397). A listener stays open while its port is wanted: a workspace joining or leaving changes its `Members` in place and the actor re-lists (`Running::relist`), so the other workspaces' TCP peers and `/connect` sessions (UDP too) survive; the docs of one that left are dropped and their sessions end.
  A port that cannot be bound (another program) leaves the workspaces on it off with its reason in `workspace_state`; nothing else is affected, and it is tried again when the list next changes. A workspace that moved there from a port of its own of the same kind stays a member of the old listener until the new one opens (`kept_for`), so the previous port keeps working.
  - Only while no other workspace asks for the old port: once one does, the kept member is dropped and the port relisted, so that workspace's console fires only its own show.
  Each listener runs on a runtime of its own; a port no one wants is closed after the new ones are opened (one whose number a new listener of the other kind needs, before), and closing stops it and waits (up to 1 s, on a thread of its own: `stop_and_wait`) until its sockets are closed.
  The duplicate-message window is the machine's `duplicate_osc_ms`, read by every actor each turn (`set_duplicate_window`).
- **Plain-text port** (UDP, **53535** for every workspace; a workspace whose `osc_text_port` setting is another port also listens there, in a listener of that port (`OwnPort::Text`) shared with any workspace that set the same one; QLab 5 manual pp. 111-113, 382):
  one datagram holding one line is read by `osc/text.rs` (`parse_text`: address starting `/`, arguments split on white space with the Network cue's rules, max 32 arguments, strings 4096 bytes) and re-encoded as an OSC datagram put on the queue that listener's OSC UDP socket feeds, as an `Event::Datagram` from the sender's IP: passcodes, sessions, dedupe, budgets and routing to docs are the OSC port's, never a second path.
  Its replies are dropped (`Event::Datagram::text`: QLab sends none to plain text, manual p. 113).
  A bad datagram is dropped and logged (reason only, never the text, at most once per `refusal_log_interval`).
  `WorkspacePorts::own`: the ports a workspace set that are not the app-wide ones, each a listener of its own (`serve_osc` for an OSC port, `text_port` alone for a text one), so a workspace's own text port has sessions apart from its own OSC port's.
  A text port that cannot be bound leaves the OSC port listening; `workspace_text_state` reports it (the app-wide listener's `Running::text_error`, or the text listener's error). A workspace's text port may not be its OSC port (refused as an edit, repaired on load). Test engines open no app-wide text port (`OscConfig::text_port` `None`).
- UDP is bound before TCP. A taken port's reason says it is in use on every platform; on Windows a port held for another socket's exclusive use or reserved by the system (WSAEACCES) reads "already in use or reserved by the system" (`bind_failure`).
- UDP replies and updates go to the peer's IP on port **53001** whatever port it sent from, unless it set another with `/udpReplyPort`. A datagram is never answered on its source port.
- TCP carries OSC 1.1 SLIP frames (END `0xC0` at both ends; `0xDB 0xDC` is a literal END, `0xDB 0xDD` a literal ESC). OSC 1.0 length-prefixed framing is not supported.
- A UDP peer is identified by its IP, a TCP peer by its connection.
- Bundle time tags are ignored: every message runs on arrival, in bundle order. Bundles are flattened (a bundle of two starts starts both).
- Without a passcode, OSC is for trusted networks only: any host can read, subscribe, and direct our replies at a forged source (bounded by the per-IP budget). The passcode travels in clear and is compared without early exit (time depends on the longer string).

## Show log
- Only while some open doc's `log_osc_in` setting is on (the actor reads it from its copies and calls `Osc::set_log_received`; off, no text is built) is every decoded message listed in `Outcome::received`, before dedupe or any rights check: at most 64 per read, the rest counted in `received_more`.
- The text (`osc::log_text`): address and arguments, control characters escaped, a `/connect`'s arguments (any case, prefix or trailing slash) replaced by `HIDDEN_PASSCODE`. A Network cue's message is written the same way.
- The OSC task sends them as one `Inbox::OscReceived` per read holding an `OscLogTicket`: at most 32 wait in the inbox; past that they are counted (`received_not_logged`, in the 10 s problems warning), never queued.
- The control loop records them as kind `osc_in`, source `osc <ip>`, only while some doc still logs OSC input, limited per source (see `engine-lifecycle` diagnostics). A Network cue's queued message is logged as `osc_out` by `control/network.rs` while its doc's `log_osc_out` is on. These rows are in addition to the `trigger` row a transport input also gets.

## Which doc a message reaches
- Workspace addresses may be prefixed `/workspace/{id}`. `{id}` is an open doc's id in **upper case** as replies write it, or its name exactly as written. An id is tried first, then the one doc with that name.
- A doc's name here, and in `/workspaces` `displayName`, is the name the app shows (`openlab_core::workspace_shown_name`): the saved file's name without its extension, whatever name the show stores inside (so `frozen.openlab` is `/workspace/frozen/...`); a never-saved doc keeps its stored name. The engine's `workspaces` list sends that name too. A name containing `/` cannot be addressed.
- A name shared by several open docs is refused with the same `error` as an unknown workspace, plus one show-log warning per peer and name (a Finder copy keeps its name).
- A message for no open workspace (other id, lower-case id, name in another case) gets one `error` with only `address` and `status` (counted `wrong_workspace`).
- **Un-prefixed workspace messages go to every open doc**, whichever window is front: `/go` fires every doc's GO. Each doc judges the message with its own passcode table, the peer's session in it, and its cues. A query gets one reply per doc, in open order, each with that doc's `workspace_id` and its address rewritten to `/workspace/{ID}/...`; a doc where it fails answers with that status.
- With no doc open, a workspace message gets the same one `error`; `/workspaces` answers `[]` and `/version` its version.
- Application-level addresses (`/version`, `/workspaces`, `/updates`, `/udpReplyPort`) are not available under the prefix (`error`).
- Matching is exact and case-sensitive: `/GO`, `/Cue/1/start`, `/cue/1/NAME`, `/cue/1/prewait` and a lower-case `/cue_id/` UUID are unknown addresses (`error`).
- Reply, input and matching-work caps hold for all docs of one datagram/read together; the fan-out never multiplies them.

## The OSC copy and the per-doc gate
- OSC keeps one workspace copy per open doc, built from a snapshot then `model_changed`, `runtime`, `document`, `video_outputs` and snapshot broadcasts, applied like a WebSocket client. Gap, failed apply, `document` with another path, or tap overflow means it asks for a new snapshot.
- A doc's copy is **not ready** while it has none yet or a snapshot it asked for is out; while the doc list is out, no copy is ready. Broadcasts for a not-ready doc wait, so no copy goes back in time.
- Input that may reach a not-ready doc waits too (but for a stop of everything, below), so no `/cue/5` resolves against a copy known wrong. Input reaching only ready docs goes at once (a console on show A is not held while show B opens).
- Reach is read from the addresses before handling. Un-prefixed messages, `/version`, `/workspaces` and undecodable packets reach every doc. `/workspace/{id}` reaches docs whose copy or list entry matches, else every not-ready doc (its name may be unknown yet). A bundle or TCP read waits whole if any message in it must.
- Order is kept: input never overtakes earlier waiting input from the same peer, nor earlier waiting input reaching a doc it reaches. A TCP close waits behind its input.
- TCP reads are decoded as they are taken (in order), at the full frame limit, and wait as whole frames; a read that ends no frame waits for nothing. Frames of a peer that may ask in no ready doc, or has input waiting, wait for every copy, and a peer that may not ask yet gets its 4 KiB limit applied as they are handled, with the right copies.
- Held input is bounded (`MAX_HELD_INPUTS` inputs and `MAX_HELD_INPUT_BYTES`, 16 MiB, each held frame counted as its bytes plus `HELD_FRAME_COST`, since every frame is its own allocation); past it input stays in the queues (datagrams beyond the UDP queue are dropped, `udp_dropped`).
- One TCP connection holds at most 64 KiB of frames besides its largest one (`MAX_HELD_BYTES_PER_PEER`; each frame counts its length plus `HELD_FRAME_COST`, so thousands of tiny frames hit it too): held input is replayed in arrival order, so a flooding peer would otherwise put a console's `/connect` behind tens of thousands of its messages. The cap falls between frames, so a message up to the 1 MiB frame limit, and what follows it within the cap, is never cut.
- A frame that was begun while input was held and finished live meets the 4 KiB limit of a stranger when it is handled, like a held one. Bound per connection: 64 KiB plus one 1 MiB frame held, plus the 1 MiB frame its decoder may have under way.
- Frames past it are dropped whole, counted in `inputs_dropped`, and the connection closed with one log line, so the peer learns of the loss rather than missing messages on a stream it trusts; frames held before them are handled, nothing after them is.
- A test that needs the copy behind holds it (`OscConfig::behind`, `Behind::on`, `test-support` builds only): the OSC task then takes no broadcast, only looks at what arrives and counts it. Never a big show and many edits to win time: how long they take is the machine's.
- A test that needs messages to wait in the control loop's line has the loop stand still (`RealLoop::hold`) until the OSC side has sent all on (`all_sent_on`). Two sockets have no order between them, so what must come second is sent once the first is in.
- A lost `model_changed` is noticed only at the next broadcast; the copy can be stale until then. For this the engine refuses `go_from` for a cue no longer on that list (`not_in_list` warning) instead of firing the old playhead cue.

## Active cue list
- `/go` and `/playhead/next|previous` act on each doc's **active** list: the one the operator is on (QLab: the list on display). It starts as the main list, the first that is not a cart (`Workspace::main_list`). A cart is never the active list: it has no playhead, so `/go "N"` or `/playhead/N` naming a cart's cue leaves the active list as it was.
- What names its list (`/cue/{list}/playhead`, `/playheadID`) moves that list's playhead and leaves the active one: `Doc::moves_aside` has the cue engine and `follow_active` treat it as a guest's (Q2148). `/playhead/{number|id}` makes the cue's list active.
- `/currentCueList` makes a list active with its playhead where it stands: `OscInput::ActiveList`, `go_to_list`, told as a `playhead` that did not move once it had its turn in the cue engine (`Input::GoToList`), behind the GOs and starts under way. The copy takes `active` from it and sends no update.
- The copy takes the active list from the engine (`snapshot.active_list`, `playhead` with `active`; rule: skill `engine-control`) and guesses nothing.
- **What acts on the active list or the cue at its playhead is not worked out on the OSC side.** It goes to the control loop as it was asked (`OscInput::Here`, `Inbox::OscHere`), which runs the same dispatcher on the show as it is in the message's turn (`control/here.rs`; `OscShow::knows_place`).
  - That is (`Here::is`): `/go` and `/auditionGo` with no number, every `/playhead/...` that names no cue, every move of a named list's playhead, `/currentCueList` set, an action on or a write to `/cue/selected` or `/cue/playhead`, a `toggle`, a step (`/+`, `/-`), a custom address of one of those.
  - Two `/playhead/nextSequence` in one packet so take two steps, and two toggles end as they began. (Two of one text within the duplicate window are one message: tell them apart by `/playbackPosition/...`.)
  - So the order of a bundle, a read or a burst is the order of the control loop's line, and each message finds the playhead as the one before it left it. Never ask the control loop a question and hold input for the answer: every stop would need a way round it.
  - Refused there (no cue at the playhead, a wrong argument, a kind without the property) it answers as any request, and the peer gets the `error` (`Osc::refused`).
  - The OSC side still judges the rights, the passcode and the address, and answers reads, from its copy: a read of the selected cue can be as old as the broadcasts. Patterns, numbers and `/cue/active` are worked out there too.
- **A stop of everything waits for no copy**: `/stop`, `/hardStop`, `/panic`, `/panicInTime` with a time it takes, `/reset` and the custom addresses of Panic All and Reset All are carried out while a snapshot is out (`stops_all_now`, by the rights the copies hold; not before every doc has one) and between two broadcasts of a backlog, which the rest of the input is taken behind (`look_at`, `arrived`: bounded as the queues are).
- **A write that hangs on the rest of the cue is worked out by the control loop too** (`worked_out`: a level inside the whole `levels`, `infiniteLoop`). The OSC copy may be behind, so two faders moved at once would each put back the other's old level. The OSC side checks it on its copy (an `error` at once), then sends `Here` with the cue's id.
- **A stop of a cue waits, but not its sound**: for one named by number or id that must wait here, `hush_waiting` posts `OscHush`, and the control loop looks the cue up in the show as it is. `HushedHere` ends it as it is dropped (`OscHushOver`, after what was sent on), so it can never stay on. At most `MAX_HUSHED_HERE`.
  - Not behind waiting input that may change a cue's number or the peer's rights (`unsettles`): nothing brings the sound back. A cue whose stop is dropped after all is stopped (skill `engine-control`).
- **The control loop judges again who may stop** (`OscJudged::may_stop`): the copy can be far behind an edit the app was told is done. A stop of everything and an `OscHush` carry the table and the rights they were judged by; if the table changed so that sessions end, the sender has the rights without a passcode. One who may not stop any more hushes nothing, and its stop passes nothing and is `denied` in its turn. Nor is a stop hushed while OSC capture waits, which may take it.
- **What waits here for a copy while everything is stopped is called off**, wherever the stop came from: each input notes when it was taken (`Taken`: its place, and `StopCounts`, which the control loop adds others' stops to and each listener its own as it sends them), and what it would start is judged by that as it is sent (`stopped_since`). What is taken after the stop plays.
- The peer of a GO or start that is called off, here or in the control loop's line, gets an `error` with a `warning`; the log gets a line now and then with the count.
- A show of another computer that is open here has no OSC: its doc is the relay's, not the control loop's, and the tap and the list OSC asks for never hold it (`collab-link.md`).
- Cue numbers are looked up in **all** lists at any depth (unique across the workspace).
- No separate selection exists: selected is the playhead (QLab's default lock). `/select/...` equals `/playhead/...`; `/cue/selected/...` equals `/cue/playhead/...`.

## Addresses
A message that succeeds gets **no reply** (actions, writes, `/updates`). A failure gets an `error` reply; an address nothing answers to gets one too. Wrong argument type or count is an `error`; nothing goes to the engine. "The list" is the active list.

| Address | Arguments | Becomes |
|---|---|---|
| `/go` | none; a non-string argument is ignored | `transport go` on the list |
| `/go "3"` | string: a cue number | `transport go_from`: playhead moves to the cue, then GO. `error` and nothing sent if no such cue, empty string, or cue inside a group |
| `/stop` | none | `transport stop_all`: every cue and preview at once; their effects ring out |
| `/hardStop` | none | `transport hard_stop_all`: as `/stop`, and what the effects still sound is cut too |
| `/panic` | none | `transport panic`: all cues fade out over the panic duration, a second panic stops everything |
| `/panicInTime` | one number, 0 to `MAX_PANIC_DURATION` | `transport panic { over }`: as `/panic`, over that time. Anything else is `error` and stops nothing (`panic_time`, asked by all that looks for a stop, so a bad one passes no queue; Q2146, Q2147) |
| `/go/{number}` | none | as `/go "{number}"`; double-GO protection and `Here` as there |
| `/thump`, `/basePath`, `/doubleGoWindowRemaining` | ignored | reads, View: `"thump"`; the show file's folder; the seconds until a GO is taken (`GoWindows`, which the control loop writes at each `GoProtection`, so the read asks it nothing) |
| `/pause`, `/resume` | none | `transport pause_all` / `resume_all` |
| `/reset` | none | `transport reset_all`: stop all, reset every cue, every list's playhead to its first cue (OSC dictionary pp. 409-412; all lists, pp. 97-98) |
| `/playhead/next`, `/playhead/previous` | none | `playhead_next` / `playhead_previous` on the list |
| `/playhead/{number}`, `/select/{number}` | none | `set_playhead_by_number` on the list holding the cue (it becomes active). `error` if no such cue or inside a group |
| `/playhead/nextSequence`, `/previousSequence`, `/none`, `/active`, `/selected` | none | `playhead_next_sequence`, `..._previous_sequence`; `set_playhead` on nothing; on the first cue of the list that runs or is paused (`first_active`, Q2149; none: `error`); nothing |
| `/playheadID/{id}`, `/select_id/{id}` | none | `set_playhead` on the list holding the cue; `/playheadID/none` as `/playhead/none`. `/select_id` with Edit or Control (`is_allowed`) |
| `/playbackPosition/...`, `/playbackPositionID/...` | as `/playhead/...`, `/playheadID/...` | the same |
| `/currentCueList`, `/currentCueListID`, `/currentCueListID/{id}` | none reads; a list's number or id | see Active cue list. A cart, a cue or no list: `error` (Q2150) |
| `/cue/{list}/playhead`, `/playheadID`, each `/{target}` too | none reads; a number or id, `next`, `previous`, `nextSequence`, `previousSequence`, `none` | `move_list_playhead`: the cue must be at the top of that list. Reads `none` for none, and by pattern; a pattern moves nothing |
| `/cueLists`, `/runningCues`, `/runningOrPausedCues`, `/selectedCues`, each `/shallow`, `/uniqueIDs`, `/uniqueIDs/shallow` | none | reads (`Form`), heavy queries |
| `/select/next`, `/select/previous` | none | same as `/playhead/...` |
| `/cue/{number}/start` | none | `transport start` |
| `/cue/{number}/stop` | none | `transport stop` at once, ignoring the cue's own fade-out (QLab-confirmed) |
| `/cue/{number}/hardStop` | none | `transport hard_stop`: as `stop`, its effects cut |
| `/cue/{number}/panic` | none | `transport panic_cue`: the cue and its contents fade over the panic duration; nothing else |
| `/cue/{number}/pause`, `/resume` | none | `transport pause` / `resume` |
| `/cue/{number}/load` | optional seconds >= 0 | `transport load` (`at` 0 if omitted) |
| `/cue/{number}/reset`, `/preview` | none | `transport reset` / `preview` |
| `/overrides/{switch}Enabled`, `/overrides/toggle{Switch}` | none or one flag; toggle none | `OscInput::Override` to control (`Inbox::Override`): one switch, the others left (references/network-cue.md); heard with network input off too |
| `/liveFadePreview`, `/toggleLiveFadePreview` | none or one flag (0/1 or boolean) | `request set_live_fade_preview { on }` (`OscInput::Request`), the menu-item switch, new state from the copy's `document.live_fade_preview`. `/liveFadePreview` alone reads (`data` true/false, View); the toggle alone flips; a flag sets; setting what it is sends nothing; other arguments: `error`. Control to set, in Show Mode too (Q1300). A change sends `/update/workspace/{ws}/liveFadePreview` |
| `/auditionGo`, `/auditionGo "3"`, `/auditionGo/3` | as `/go`; the number may be a cue list's | `go` / `go_from` with `audition` (PB-09, Q1974). `/go` and every other address play in the show whatever always audition says (Q1774) |
| `/alwaysAudition`, `/alwaysAudition/toggle` | none reads; a flag or `"toggle"` | `request set_always_audition`, sent whatever the copy says (on and off back to back must end off). Edit to set (QLab's table). `/update/.../alwaysAudition` |
| `/auditionMonitors`, `/auditionMonitors/toggle`, `/toggleAuditionMonitors` | as above | `request set_audition_windows { open, every }`; reads true when every stage's `audition_window` is (`video_outputs`, kept in the mirror). Edit or Control, the last Edit alone (`is_allowed`; Q1975). `/update/.../auditionMonitors`. No video output: refused with a `warning` |
| `/cue/{number}/auditionGo` | none | `go_from` with `audition`; in a group or cart `start` with `audition`; a list named so: its `go` (Q1976) |
| `/cue/{number}/auditionPreview`; `/isAuditioning`, `/isChildAuditioning` | none | `preview` with `audition`; read only, from the snapshot's and `runtime`'s `auditioning` (a group, list or cart for the second, at any depth, else `error`) |
| `/new`, `/move/{id}`, `/delete/{number}`, `/delete/selected`, `/delete/active`, `/delete_id/{id}`, `/renumber`, `/undo`, `/redo`, `/save`, `/showMode`, `/toggleEditShowMode` | see `references/editing.md` | `Address::Show(ShowWord)`: always worked out by the control loop (`Control::osc_word`) as the message an app sends; no pattern |
| `/listen`, `/ignore`, each with an event and a detail after it | none | `Address::Listen`: the peer is told of these events from now on, or no more (`references/events.md`). No reply; an argument or an unknown event is `error` |
| `/cue/{number}/name`, `/notes` | one string | `command set_cue_property` |
| `/cue/{number}/number` | string, int or float; empty string clears | `command set_cue_numbers` |
| `/cue/{number}/preWait`, `/postWait` | one number, 0 to 86400 (a day) | `command set_cue_property`. A Wait cue's post-wait is its duration: read as the duration, and core writes the duration (Q350) |
| `/cue/{number}/duration` | one number, 0 to 86400 | `command set_cue_property` `duration`, Wait, Fade, Network, Mic and Timecode cues only (`writes::takes`; `error` for others; a positive one on a Network cue makes it resend). Read: a Wait, Fade or Network cue's duration, an Audio cue's action length from the media durations the copy follows (`error` while unknown), 0 for an instant cue, a Group's shown length (Q356), `error` for a Network cue on a text or hex patch, read or written (Q1490) |
| `/cue/{number}/armed`, `/flagged` | int 0/1 or OSC boolean | `command set_cue_property` |
| `/cue/{number}/{switch}/toggle`, `/{switch} "toggle"` | none | the other way round of what the control loop has (`toggle_here`), for `CueField::is_switch`, core's `OSC_DICTIONARY_SWITCHES` and a named list's `armed` and `flagged`. As any write: Edit, each match of a pattern |
| `/cue/{number}/{field}/+`, `/-`, each also `/{step}` | the step, or none with it in the address | `Verb::Step`: `step_asked` judges the message, the control loop works out the value (`writes::stepped`) and sends it through the field's plain write (see Steps below). Edit |
| `/cue/{number}/opacity`, `/layer`, `/fillStage`, `/fillStyle`, `/smooth`, `/preserveAspectRatio`, `/cropTop` ... `/cropRight` | opacity 0 to 1; layer whole 0 to 1000; fill style int 0 fit, 1 fill, 2 stretch; flags 0/1 or boolean; crop pixels 0 to 16384 | Video cues only, opacity, layer and scale lock Text cues too (`error` for others): `kind_fields` with the one field (a crop edge alone; core merges it, so edges sent back to back all hold). No rotation or anchor (Q446) |
| `/cue/{number}/translation`, `/scale`, each also `/x`, `/y` | two numbers, or one; within 65536 and 100 | Video and Text cues: `kind_fields` with the parts sent, merged by core as a crop edge. The scale lock is not applied (Q2067) |
| `/cue/{number}/colorName`, `/continueMode` | a colour of `CueColor::from_shared_name`; 0, 1, 2 | `set_cue_property`; `colorName` also of a list named by id or number |
| `/cue/{number}/startTime`, `/endTime`, `/playCount`, `/text` | seconds; whole from 1; a string to `MAX_TEXT_CUE_BYTES` | `kind_fields`. An end not after the start is refused by core, answered through `tell_refused`. `playCount` and `infiniteLoop` are the cue's own loop (`writes::own_loop`): none for a cue with slices (Q2065) |
| `/cue/{number}/fileTarget` | a path | `set_cue_property` `media` (`set_file`): whole, `~/`, or from the show's folder (refused before a first save). Network names (`//host`, `\\host`) are refused: opening one would show the host who is signed in (Q2066) |
| `/cue/{number}/level`, `/level/{in}/{out}`, `/sliderLevel`, `/sliderLevel/{out}` | place, then dB or `"-inf"` | Audio, Video, Mic. `CueField::Level(Some(place))`: `select` takes the arguments that name the place, and `path` puts it back in a pattern's replies. See the invariant below on `worked_out` (Q2063, Q2064) |
| `/cue/{number}/levels`, `/sliderLevels` | read only | rows for the channels of the file or Mic, or as far as a level is set |
| `/cue/{number}/rate` | number above 0 | Audio and Video cues only (`error` for others): `kind_fields` `rate`, held at 0.03 to 33 here; 0, a negative or no number is `error`. A cue that plays follows at once |
| `/cue/{number}/preservePitch` | flag 0/1 or boolean | Audio and Video cues only: `kind_fields` `preserve_pitch` |
| `/cue/{number}/cartPosition` | read only | `[row, column]` of `cue.cart_position`, `[0, 0]` when none (QLab 5 manual pp. 458-461). The `/row` and `/column` selectors are 4-part addresses `OSC_DICTIONARY_SHAPES` does not hold, so they are not built |
| `/cue_id/{list}/cartRows`, `/cartColumns` | read only | `OscShow::cart_grid`; a cue, or a list that is not a cart, has none: `error` when named by id, skipped by a pattern (`list_verb`). `/cue_id/{id}` and `/cue/{number}` name a list when no cue has that id or number (`cue_message`, `OscShow::list_by_number`); a list named so that answers nothing is `error` (pp. 478-481) |
| `/cue/{list}/start`, `/cue_id/{list}/start` | none | `start_list`: the list or cart itself (`named_list_verb`; Q1716). `notes`, `armed` and `flagged` of a list named so are read and written (`set_cue_list_property`). A pattern does none of these |
| `/cue/{number}/pathSmooth` | flag 0/1 or boolean | Fade and Network cues only (`error` for others): `kind_fields` `path { smooth }` (#870) |
| `/cue/{number}/targetMode` | int 0 or 1 | Fade and Reset cues only: `kind_fields` `target_type` (`0` cue, `1` patch; QLab 5 manual p. 570); reads `0` or `1` |
| `/cue/{number}/patchTargetID` | string (a unique id) | Fade and Reset cues only: `kind_fields` `target_patch`; reads the patch's id upper case, empty for none |
| `/cue/{number}/cueTargetNumber`, `/cueTargetID` | a cue number (string, int or float); a unique id | `command set_cue_property` `target` (`OscShow::new_target`): a cue, else a cue list or cart (`Workspace::target_numbered`, `target`). Empty, or `none` for the id, clears. Nothing so called, a pair `target_refused` refuses or a cue with no cue target: `error`. Reads the target's number (empty: none) and its id (`none`: no target) (QLab 5 manual p. 462; Q1904) |
| `/cue/{number}/fadeType`, `/fadeFrom`, `/fadeTo`, `/fadeNumberType`, `/fps` | fadeType 0/1/2 (none, 1D, 2D); from and to within 1e9; number type 0 integers, 1 floats; fps whole 1 to 120 | Network cues only (`error` for others): `kind_fields` `fade_type`, `fade_from`, `fade_to`, `number_type`, `fps` (Q1490). On a text or hex patch all are `error`, read or written. Out of range is `error`, refused whole |
| (no effect) | `fadeFrom`, `fadeTo` on a cue not set to 1D; `fadeNumberType` on one not fading | accepted, nothing changes (`OscShow::writes_take_effect`, judged on the OSC copy of the show, so one sent before the copy shows the fade type is dropped; Q1491) |
| `/cue/{number}/{property}` | none | reply with current value. Also readable, read-only: `uniqueID`, `isLoaded`, `isRunning`, `isPaused`, `isBroken` (a write is `error`) |
| `/cue/{number}/playlist/doCrossfade` (a switch), `/playlist/crossfade/duration` (seconds; `+`, `-`) | value to set | playlist groups only. Worked out from the whole crossfade (`worked_out`, `CueProperty::Crossfade`), so the control loop does it when the copy may be behind. `playlistCrossfade`, `playlistCrossfadeDuration` are aliases |
| `/cue/{number}/playlist/doLoop`, `doShuffle` (switches; `playlistLoop`, `playlistShuffle`) | value to set | playlist groups only; `worked_out` makes the whole `GroupMode`, the edit the inspector makes |
| `/cue/{number}/playlist/currentCue`, `currentCueID` | a child (Control) | reads come from `PlaylistCurrents`, which the control loop publishes beside its messages (no wire message says which child a playlist is on: two can play with no crossfade); a write is the `playlist_go` transport action, not an edit; the control loop refuses one that starts nothing (`press`), so the peer gets an `error`. A child is looked up among the group's direct children only |
| `/cue/{number}/playlist/next`, `/previous` | none; Control | `TransportAction::PlaylistNext`, `PlaylistPrevious`; a cue that is not a playlist group is `error` |
| `/cue/{number}/type`, `/defaultName`, `/displayName`, `/listName`, `/colorName` (`/live`), `/continueMode`, `/currentDuration`, `/isActionRunning`, `/isOverridden`, `/isTailingOut`, `/isNextInPlaylist`, `/isCrossfadingOut`, `/isChildFlagged`, `/hasFileTargets`, `/hasCueTargets`, `/allowsEditingDuration`, `/fileTarget` | read only | from the copy (`property_of`). Colours by QLab's names (`CueColor::shared_name`). `isOverridden`: `is_overridden`, by the engine's switches (Q2060) |
| `/cue/{number}/actionElapsed`, `/preWaitElapsed`, `/postWaitElapsed` and their `percent...` | read only | from `LatestProgress`: the last `progress` of each doc, noted by the tap beside its queue (never in it: no backlog, no wake), a cue that goes idle taken out. Percent is a share, 0 to 1 (Q2058). No update is sent for them |
| `/cue/{number}/children`, `/shallow`, `/uniqueIDs`, `/uniqueIDs/shallow` | read only | a group's cues, or a list's or cart's named by id or number, as cue objects; `[]` for other cues (Q2059). Always a heavy query |
| `/cue/{number}/valuesForKeys` | one JSON list of words, at most `MAX_KEYS_BYTES` | always a read, by any argument, so View; heavy; one look through the show for all its words (`cue_properties`). Unknown words and values the cue lacks are left out (Q354); not a list: `error` |
| `/cue/{number}/valuesForKeysWithArguments` | one JSON object, each word with a list | the same; the arguments may only name a level (`select`), so it never writes |
| `/cue_id/{ID}/...` | as `/cue/{number}/...` | cue found by id (UUID, upper case) |
| `/cue/selected/{verb}`, `/cue/playhead/{verb}` | as the verb | cue at the active list's playhead: reads, writes and actions (QLab 5.6.5 measured, Q359) |
| `/cue/active/{verb}` | as the verb | every running cue: a read answers per cue, a write or action reaches each (Q359) |
| any other address | none | `error` (`unknown_address`). A cue has no OSC address of its own (QLab 5 starts a cue by number or id); an `osc` key in an older show's triggers is ignored |

Not implemented: Fade cues' levels, slices, `/live` of anything but levels, rate, opacity, translation and scale (a Load cue's time has no address, as in QLab: Q354), other QLab application and workspace queries.

- A value out of range (or a field the cue's kind has not) is answered `error` by OSC itself, at once; an edit the engine refuses later gets its `error` then (`tell_refused`).
- A refused change to a cue's property is counted (`writes_refused`) and named in the 10 s problems warning; refused reads are not, as a remote polls words openLab lacks.
- A verb may have several words (`children/shallow`). Its first is in core's `OSC_DICTIONARY_DEEP_CUE_WORDS`, so no custom address goes on from it; `/cue/1/x/y` stays free.
- A pattern's read stops at the target where what it wrote passes `MAX_REPLY_BYTES_PER_CALL`, or past `MAX_VALUES` words asked for, known or not (counted `matches_capped`; the list of words is read once for a message): the rest would be built only to be thrown away, and a GO behind it would wait.
- The addresses are the `WORDS`, `CUE_VERBS` and `SHAPES` tables in `osc/dispatch.rs` (`parse_rest` answers no longer address outside `SHAPES` but a verb of several words). Each needs its own table row (first cell the address) in `docs/osc.md`, the user reference: test `every_address_osc_answers_is_in_the_user_reference` fails otherwise, and for a shape without rows in its list; a change to that page runs the engine job.
- Update `docs/osc.md` with any address or user-visible OSC behaviour change.

### Live values (`/live` last)
- `Verb::Live(field)` and `Verb::Step { live: true }`; `CueField::is_live` lists the fields, `writes::live_params` what each sets. `verb_of` takes the last part off first, so `/live/+` is unknown; `colorName/live` is a plain read of its own.
- **Only the control loop knows them**: reads and writes go there as `Here` with the cue's id, one for each cue of a pattern. The copy only says whether the cue has the value (`OscShow::live_value`). `Standing` answers from `CueEngine::live_values` over the saved value.
- **A write is `Input::SetLive`** (skill `cue-engine`, `fade-levels.md`), never a `Command`: no history, unsaved mark or broadcast. Show Mode allows it. What the cue engine has no run for, it drops: `ok`.
- Any finite number is taken and held at the limit (`writes::live_stepped`, and the cue engine again); a rate that is 0 or less is an `error`, as a saved one is (`rate_arg`), and a step of it stops at the lowest.
- **Rights:** a write needs Control and not Edit; a read View or Control (`is_allowed`).
- **A read is answered as an edit is** (`OscAnswer`, `tell_done`): at most `MAX_WORDS_WAITING` of them unanswered (`reads`) and 100 ms of them at once (`Engine::osc_reads`), both apart from the edits' so that a View peer refuses nobody's save. Past either: `error` with a reason. Each cue of a pattern answers under its own address (`own_path`).
- **A pattern's read is a heavy query**: it is sent on only when no input waits, or a few a second would keep a GO out for good, and it stops at the first cue there is no room for.
- **A flood of writes** is held as any OSC input: `max_inflight` unanswered, `MAX_WAIT` of work a wake, with stops of everything ahead. No two are joined: each is a map entry and one ramp.

### Steps (`/+`, `/-`)
- `CueField::takes_steps` is the list of fields (Q2186); a new writable number, time or level goes there, a list of choices in `choices` too.
- **One path:** a step becomes the plain write of what it comes to, so no limit is written a second time. Plain writes that hold a value at a limit instead of refusing it: the rate (`step` compares with `rate_arg`), a level (`level_stepped`, by `LevelLimits::apply`) and a Timecode cue's duration (`lasts`, which also keeps a step from making a duration endless).
- **Never worked out on the OSC side's copy**, which may be behind: `Here` carries the cue's id and the step. So a limit is told late (`tell_refused`), with no reason; what no cue takes is refused at once, with one.
- A value read for a step is the one a read gives (`writes::value`, `action_length`, shared with the copy), rounded to nine decimals (`tidy`); a 32-bit float step is read as the decimal it was typed as.
- `/cue/{list}/playhead/+` is a cue numbered `+`. The repeat filter drops an equal step like any message (Q2188).

### Custom addresses and capture (Workspace Settings, Controls, OSC)
- `settings.osc_controls` maps a workspace action (`OscControlAction`: GO, Preview Selected, Load, Panic Selected, Pause or Resume Selected, Playhead Previous/Next, Playhead Previous/Next Sequence, Panic All, Pause All, Resume All, Reset All) to an address of the user's. Exact and case-sensitive; arguments ignored.
- In `doc_message`, an `Address::Other` whose path (prefix taken off, one trailing slash dropped) equals one becomes `Address::Control(action)` with no arguments, then goes through the same rights check (Control) and `resolve` as the dictionary address: GO is `/go`, the selected verbs `/cue/selected/{verb}`, the all-workspace ones `/panic`, `/pause`, `/resume`, `/reset`. Pause or Resume Selected: a paused or broken cue resumes, a running one pauses, an idle one does nothing (Q1455).
- The two audition actions (`audition_go`, `audition_preview`) resolve as `/auditionGo` and `/cue/selected/auditionPreview` with no arguments do, the same right (Control) and reply, with `audition` set on what they send (`auditioned`, which drops anything else). A cue the engine refuses to audition is a line in the show log.
- The Sequence actions are `/playhead/nextSequence` and `/playhead/previousSequence`.
- A new dictionary word takes a custom address away from a show that has it: the load drops it with a warning that names address and action (`IssueKind::OscControlDropped`), and the changelog says so.
- Core's `check_osc_control` judges an address on every path (the `osc_control` setting edit, load repair): syntax and limits, another action's address, and the dictionary (`OSC_DICTIONARY_WORDS`/`OSC_DICTIONARY_SHAPES`, which `osc/dispatch.rs` uses as its own `SHAPES`; test `the_custom_address_rules_know_every_dictionary_address` keeps the word list equal to `WORDS`). So a custom address never shadows a dictionary one.
- Capture: `set_osc_capture { on }` puts a serial in `document.osc_capture`. The OSC task takes the first message (not `/connect`) that reaches a doc whose copy holds a serial it has not yet captured, whatever the peer's rights, while the doc allows OSC; the message does nothing else. It goes to control as `Inbox::OscCaptured`, which acts only if the serial is still the doc's, ends the wait (`document`) and sends `osc_captured { address }`.
- No capture wait in Show Mode: entering it ends one and `on` is `command_refused` (Q1456), so a wait cannot swallow a console's GO in a show. The OSC task judges the wait from its copy, which learns of Show Mode one `document` later, so the app ends a wait itself before it enters Show Mode.

### Patterns
The cue-number part of `/cue/{number}/{verb}` is a pattern when it has `*`, `?`, `[...]` or `{a,b}`: `*` any run (also none), `?` one char, `[abc]`/`[a-c]` one of, `[!a-c]` none of, `{a,b}` one alternative (not nested). It is matched against every cue number in every list and inside groups, in workspace order (list, then cues, a group before its children), and acts on or answers for **every match**.
- A read answers once per match, with the matched cue's own address in the JSON (`/workspace/{ID}/cue/3/name`, or `/cue_id/{ID}/name` for a numberless cue); the OSC reply address is `/reply/` plus the address asked.
- A pattern also matches cue lists by their number (`*` matches a list with none): a list answers `name`, `number` (`""` when it has none) and `uniqueID`, and a cart its grid, at its number's address (its `cue_id` one when it has none), and is skipped by other properties and by actions. A match lacking the property gets its own `error`.
- An action is sent per matched cue, in order. A write reaches every match. A wrong argument is an `error` per match.
- No match, or an invalid pattern (unclosed `[`/`{`, nested `{`, stray `]`/`}`, over 64 alternatives): one `error`.
- Pattern characters elsewhere are not expanded: the address is unknown (`error`).
- Work is bounded: 1024 matches (`matches_capped`), 64 alternatives, 1M matching steps per read for all its messages, cue numbers over 256 characters never match by pattern.

## Connecting and the passcode (NET-02)
- The doc keeps a passcode table (`settings.osc_access`; stored shape in `docs/file-format.md`): rows of passcode + View/Edit/Control (Edit and Control need View) and a **No Passcode** row.
- A peer that has not connected has the No Passcode rights; `/connect` with a table passcode gives that row's rights.
- A new doc: No Passcode none, one random 4-digit passcode (1000-9999) with all rights.
- With no rows, any `/connect` argument is accepted and gives the No Passcode rights. Editing commands: `AddOscPasscode`, `RemoveOscPasscode`, `SetOscRights` (see skill `edit-commands`).
- `/connect` forms: `/connect`, `/workspace/{ID}/connect`. Reply `{"status":"ok","data":"ok:view|edit"}`: `ok:` plus the rights joined by `|` in order view, edit, control (`ok:` alone for none). A wrong passcode is `{"status":"ok","data":"badpass"}` (status `ok`). A lockout is `denied`; a full peer table is `error`.
- **Send the passcode as a string.** An int/long argument never matches (leading zeros are ambiguous) and counts as wrong. Another type or several arguments are wrong when the table has rows.
- `/connect` with no argument connects with the No Passcode rights: stores nothing, takes no slot, counts no failure, is not a known address.
- Session, rights and known addresses are **per peer and per doc**; connecting to one doc leaves another locked. An un-prefixed `/connect` is answered by every doc against its own table. If some open doc accepts the passcode it is not a guess in the others (they answer `badpass` uncounted), so a console sending each doc's passcode un-prefixed cannot lock itself out. A passcode no doc accepts is one failure.
- A table edit ends sessions when a row was removed or changed or No Passcode changed; adding a row keeps them (adding a passcode mid-show must not disconnect consoles). It keeps known addresses.
- Sessions also end when the doc closes or its copy holds another workspace id (known addresses forgotten too), when a TCP connection closes, and for UDP after **60 s of silence** (any message to any doc renews all; as QLab). A silent UDP console must `/connect` again and meanwhile gets `denied`; a display that only listens must send something each minute or use TCP. A bare `/updates 1` after expiry resubscribes (unlike QLab).
- A connected UDP peer is only an IP, so any packet from that IP, forged included, can switch its `/updates` on or off; it cannot disconnect it.

## Rights
- `settings.osc_enabled` off (Workspace Settings, OSC): that doc is judged by a table that grants nothing, so every message to it is `denied` (`/connect` included) and sessions made before end when its copy sees the change. Other docs and the app's own engine connection are unaffected.
Every message except `/connect`, `/version`, `/workspaces` and `/updates` needs a right in the doc it reaches. A peer lacking it gets a `denied` reply over **both** UDP and TCP: `address`, `status`, and `workspace_id` (application messages such as `/udpReplyPort`: no `workspace_id`). A UDP `denied` to a peer without View is held to the strict byte budget and 1400 bytes.

| Right | Allows |
|---|---|
| View | every read (`/liveFadePreview` without argument, `/cue/{n}/{prop}` without argument, `selected|playhead|active`, `/cueLists`, `/runningCues`, `/runningOrPausedCues`, `/selectedCues`, `/playheadID`), `/showMode` without argument, `/thump`, writing `notes`, `/udpReplyPort`, `/listen` and `/ignore`. A peer without View has the strict reply budget and the 4 KiB frame limit |
| Edit | the addresses that edit, save and switch Show Mode (`references/editing.md`); `/alwaysAudition` and the audition windows; writing `name`, `number`, `preWait`, `postWait`, `duration`, `armed`, `flagged`, a Video cue's geometry fields; `/select/...`. (A read-only property write is refused as `error` once allowed) |
| Control | a live value set or stepped (`/live`; read with View or Control), a custom address (Controls, OSC page), the audition GO and preview addresses, setting `/auditionMonitors`, `/go`, `/stop`, `/hardStop`, `/panic`, `/pause`, `/resume`, `/reset`, `/playhead/...`, `/toggleLiveFadePreview`, setting `/liveFadePreview`, cue verbs (start, stop, hardStop, panic, pause, resume, load, reset, preview; by number, id or pattern), and any address nothing answers to |

- An address nothing answers to is classed with transport and needs Control: a peer without it gets `denied`, any other peer `error`.
- Edit or Control without View are cleared on load (warning) and ignored by the access check, so a broken table never grants more than it says.
- `/updates` works at any level (no right, no reply). Update data is sent only to subscribers that have View **when it goes out**; a subscriber without View keeps its subscription and starts receiving once it gets View.
- A TCP peer's `/udpReplyPort` is ignored without a reply, whatever its rights.
- Only name, notes and pre-wait writes were measured in QLab; the rest of the table follows QLab's documented rights table by analogy (assumed).

## Lockout (differs from QLab on purpose)
- Wrong passcodes are counted per remote IP across all docs, and for TCP too (reconnecting does not reset). A correct passcode does not reset the count; failures age out. After **5** wrong from one IP it is locked out **30 s**: `/connect` is `denied` without checking the passcode.
- Globally, **50** wrong in **60 s** make every new `/connect` `denied` until the window ends (rotating forged sources gets no free guesses). Counts are shared by all docs, so trying docs in turn gives no fresh budget.
- A wrong `/connect` from a connected peer answers `badpass`, changes nothing, but **counts**; while its IP is locked out its `/connect` is `denied`, even with the right passcode. Without this a View peer could search the table for a Control row without limit.
- **Known addresses**: each doc remembers up to 64 IPs that completed `/connect`. A correct passcode from a known address passes the global budget (so forged wrong guesses cannot stop the operator's console reconnecting) but never that IP's own lockout; wrong guesses during a lockout still count and extend it. A wrong passcode from a known address is refused.
- Trade-off: a device that never connected can be blocked during an attack.
- A multi-address attacker (an IPv6 /64) is bounded only by the global budget, so a 4-digit passcode falls in about 3 hours at most. The settings window only makes four-digit codes (QLab's rule), so on a network you do not control keep No Passcode off and the table's rights narrow.
- Passcodes added by command are 1 to 32 ASCII digits, at most 16 rows; the Mac app's table (Workspace Settings > OSC) takes exactly four digits, edits a code as a remove and an add in one transaction, and sends `SetOscRights` with all three rights at once. If the OS random source fails, the default passcode comes from the clock and a warning is logged.
- Recovery: wait 30 s without a wrong guess, use another IP, or stay connected (a connected peer keeps its rights through lockouts).

## Identical messages
A message with the same address and arguments as the peer's previous one, arriving less than the duplicate window (**100 ms** by default; the `duplicate_osc_ms` preference, 0 turns it off) after it, is dropped: no action, no reply (`/go` included; QLab-measured).
Time is arrival, not handling time; frames from one TCP read share its arrival time. A repeat is judged by what the peer sent, in order of arrival, however late it is handled: input that waits is noted as it arrives (`Dedupe::sent`), a passing stop of everything is a repeat only of one that was handled, and two waiting messages with a passing one between them are no repeat (`Turn`).
Only the last message per peer is remembered and a dropped repeat does not renew the time. Memory: one fingerprint for at most 1024 peers. A client polling the same query faster than every 100 ms sees some polls unanswered.

## Differences from QLab (deliberate; do not "fix")
- Lockout is our stricter shared guard; QLab backs off per TCP connection, unshared. Replies are QLab's (`denied`).
- Updates are sent once, not twice. A bare `/updates 1` resubscribes after lapse.
- A reply too large for a datagram becomes an `error` reply; QLab sends nothing.
- `/version` is openLab's version. Cue `type` names other than Audio, Group, Cue List are ours (not measured; assumed).
- Cue lists answer patterns only for `name`, `number`, `uniqueID` (and a cart for `cartRows`, `cartColumns`).
- An out-of-range `duration` is refused whole; QLab sets 0 and answers `error` for a negative one, and 0 without a reply for a string (Q353). A Load cue's time has no address, as in QLab (Q354).
- `/new`, `/move`, `/delete`, `/delete_id`, `/renumber`, `/undo` and `/redo` are refused in Show Mode (Q2173).
- No other application/workspace queries.

## References
- `references/input-off.md`: read when touching the network input switches, a new address (is it heard with input off?), or what counts as this computer.
- `references/updates-and-queries.md`: read when touching `/updates`, `/udpReplyPort`, update messages, reply JSON, queries or cue objects.
- `references/editing.md`: read when touching `/new`, `/move`, `/delete`, `/renumber`, `/undo`, `/redo`, `/save` or the Show Mode addresses (`osc/words.rs`, `control/osc_words.rs`).
- `references/events.md`: read when touching `/listen`, `/ignore`, what an event is told of, its limits, or `Action::Went`.
- `references/listener-limits.md`: read when touching sockets, the task, TCP/UDP caps, byte budgets, held input, counters, or reviewing OSC for flood, reflection or hang risk.
- `references/network-cue.md`: read when touching Network cue sending, `control/netout/`, network patches, look-ups or the output overrides (replies, updates and events obey them too).
- Skill `engine-ws-server` for the hub tap the OSC copy is fed from; `docs/protocol.md` for the WebSocket messages OSC reuses.
