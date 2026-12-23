---
name: midi
description: "Load when changing or reviewing MIDI: devices and the MIDI thread (engine control/midi/), cue MIDI triggers, workspace MIDI controls and MSC, MIDI capture, MIDI overrides, MIDI patches, the MIDI cue and its fades (core midi.rs), or MIDI log rows."
---

# MIDI (TRG-02, CT-31, PB-10)

MIDI in openLab follows QLab 5's manual pp. 102-104 (workspace MIDI controls, MSC receive), 129 (cue MIDI triggers), 162 (override controls), 353-355 and 373-375 (MIDI cue).

Wire shapes: `docs/protocol.md` (`list_midi_devices`, `set_midi_capture`, `midi_captured`, `midi_devices`, `set_output_overrides` `midi`, `midi_in`/`midi_out` log records).
File shapes: `docs/file-format.md` (§4.10 MIDI patches, `settings.midi_controls`, `log_midi_in`/`log_midi_out`, `triggers.midi`, the `midi` cue kind). Assumed behaviour: skill `qlab-behaviour` rows Q1520 to Q1532 and Q1560 to Q1565.

## Must not break
- MIDI never blocks the control thread. Device listing, opening, receiving and sending run on the MIDI thread (`openlab-midi`, `control/midi/io.rs`); the system's input callbacks (CoreMIDI's, midir's elsewhere) only parse and queue. The control thread only `try_send`s.
- Everything is bounded.
  - Input: a turn of the control loop acts on at most 64 messages (`MIDI_EVENTS_PER_TURN`) and at most 512 wait for the next ticks (`MAX_MIDI_WAITING`; more are refused and counted, logged at most once a second).
    A stop, pause, panic or reset, a key's release that stops and a note that fires a Stop cue neither wait nor count (skill `engine-control`, "Stops against waiting starts").
    Only the control thread can tell them, so messages it has not read yet are bounded apart, at 65,536 (`MAX_MIDI_UNREAD`): that many come only while the loop stands still.
  - a packet of more than 64 messages is handed over in parts, 64 devices a list, 1024 sends waiting (`MAX_SENDS_WAITING`; more fail as a `midi_send_failed` notice).
  - Garbage bytes never panic (fuzzed: `fuzz/fuzz_targets/midi.rs`, body `fuzz/src/midi_input.rs`, run on stable by core's `tests/fuzz_midi.rs` over `fuzz/midi-seeds`; `parse_midi` is total: running status, real-time bytes inside messages, cut-off and over-long SysEx all handled).
- A device plugged in after start, or one that comes back, is listed and opened. A name whose device changed between looks is closed and reopened at once.
  - macOS: CoreMIDI tells a process of device changes only through the run loop of the thread that made its first client. So the MIDI thread makes one client at its start (before any other in the process; one System MIDI per process), keeps it for its life and runs its run loop between jobs (waits of at most 50 ms).
  - Nothing makes a client per look, open or send: CoreMIDI frees a client only at exit.
- A device that leaves breaks only the MIDI cues on its patch (`midi_device_missing`, the device named), never anything else; the show goes on. Its return clears the mark at the next list (every second). An input that returns is reopened by the MIDI thread; nothing in the workspace changes.
- A failed send is a warning (`midi_send_failed`, paced per cue), never a broken cue: the cue completes as if it had sent, as a Network cue does.
- An override is engine memory only (never saved, not an edit, no dirty mark); it holds a kind of input or output back, and an overridden cue still runs and completes.
- Every path that makes MIDI data validates it the same way: show-file load repairs with warnings (core `validate.rs`), commands and paste refuse what load would repair, through that same validation (a refusal naming the field: `MIDI trigger`, `MIDI controls`, `MIDI channel` and the other MIDI cue fields), and a patch's device name through `midi_device_problem`. A SysEx text that does not parse is accepted and shows the cue broken (`midi_sysex_invalid`), as QLab keeps it.

## Shape
- Core (`openlab-core`, pure): `midi.rs` has the byte reader (`parse_midi` into `MidiEvent::Voice`, `Msc`, `SysEx { malformed_msc }` or `Quarter`), `VoiceMessage`, `MscMessage` (bytes and parse; formats answered 01 lighting, 10 sound, 30 video, 7F all), `ByteMatch` (`any`, `n`, `>n`, `<n`), `MidiTrigger::fires` / `released_by`, `MidiControls::actions_for` / `hears_msc`, `MidiPatch`, `MidiCue` (`single_message`, `value_at` for fades, `repair`, `problem`), `MidiOverrides`.
  - `MidiEvent::Quarter` is an MTC quarter frame's data byte (TRG-04); every other system common message is dropped.
- Cue engine: a MIDI cue's message is `Action::SendMidi { cue, at, patch, bytes }` (on start; a preview sends too, without moving the playhead). A fade runs as the Network cue's resend does (`cue_engine/send.rs`, `Payload::Midi`): at most `MIDI_FADE_RATE` (30) messages a second, a value only when it changed, the end value always; pause holds it, stop, panic and reset end it. `Input::MidiOutputs { devices }` tells it the output devices; until the first, no cue reads `midi_device_missing`.
- Engine (`control/midi/`): `io.rs` the MIDI thread and its `Backend` trait; `virtual_midi.rs` (test-support only) devices a test plugs, unplugs, plays into and reads; `mod.rs` the control side. An input opens every port of its name.
  - `mac.rs` the CoreMIDI backend: one client, an input port per source, one output port, SysEx split over packets held up to 4 KiB; `Backend::pump` runs the run loop, `replaced` names devices that changed under the same name.
  - `system.rs` the midir backend for Windows (WinMM) and Linux (ALSA): a new midir handle per look, which holds nothing past the call.
- `MidiConfig`: `Off` (the offline driver, unless a test sets one), `System` (the real host), `Virtual` (a test-support engine on its virtual device; app tests drive it over the protocol with `midi_plug`, `midi_unplug`, `midi_play` and `midi_sent`, handled in `control/virtual_device.rs`, each answered once the control loop has the change).
  - The only test on this machine's MIDI is the macOS hot-plug one in `tests/control/midi.rs`, with a CoreMIDI source in a child process (one made in the engine's own process is listed without the run loop, so it would prove nothing); a machine that refuses one says skipped.

## Received messages (control side, `Control::midi_news`)
Each event goes to every open doc, in open order (`DocCx::midi_event`):
0. MTC (TRG-04): a `Quarter`, and every SysEx, also go to the doc's cue lists that follow MTC from that input (`control/timecode_in.rs`; `MtcReader` in core `timecode_follow.rs` reads quarter-frame sets and full frames). A quarter frame is never logged and does nothing else; the MIDI overrides do not apply to it (the timecode input override does, at the follower: skill `engine-control`).
1. Log: a `midi_in` record while the doc's `log_midi_in` is on, marked when that input kind is overridden (rate-limited as OSC).
2. Overrides: an overridden kind stops here.
3. Voice: a capture wait (`set_midi_capture`) takes the message, on any channel, and it does nothing else; the app judges the channel (a trigger keeps it; a controls row wants the workspace's, else keeps waiting and says why).
   Otherwise the workspace's MIDI controls (`musical` on, on the channel) run their actions as the OSC controls do (selected = the active list's playhead; the active list: skill `engine-control`), each cue list and cart whose own trigger fires is started (`start_list`).
   A list does not start when the message is also a workspace control, with a warning (skill `engine-control` "One incoming event"). Then each cue whose trigger fires starts as a `start` would (the playhead stays); a note-on trigger's release (`released_by`) is `TriggerReleased`. Anything acted on is a `trigger` record.
   `audition_go` and `audition_preview` are GO and Preview Selected as auditions; one refused (a cue with a picture) logs a warning.
4. MSC: answered when `msc` is on and the device ID is the workspace's or 127. GO/STOP/RESUME/LOAD/RESET with a number act on that cue, else on all (GO: the active list's GO; LOAD: the standing-by cue); ALL_OFF is Panic. A Q List limits the number to that list. A list or number that names nothing is a `warn` row, nothing else.
   - STANDBY± moves the playhead one cue (as Playhead Next/Previous), SEQUENCE± one cue sequence (`playhead_next_sequence`/`playhead_previous_sequence`, `CueEngine::sequence_step`: down, where a GO on the playhead's cue would put it; up, the first cue of the sequence before it), as the workspace controls' Playhead Next/Previous Sequence rows do (MIDI and custom OSC).
   - A malformed MSC (MSC framing that does not read, a command the standard does not define, or one cut short after `F0 7F <id>`, to this doc's device ID or 127 while it answers MSC) is a `warn` row with its bytes. Well-formed MSC with a command the standard defines and openLab does not answer (SET, a console's faders) is not malformed and gives no row.
   - `parse_midi` ends a SysEx at any status byte but `F7` (and a packet's end), as MIDI says, and reads on from that byte; the CoreMIDI backend hands on a held SysEx a status byte abandons, so a cut-off MSC warns there too. SysEx `midi_in` rows show the first 16 bytes. These warnings count against the device's `midi_in` allowance (50 rows per 10 s).

## Sends (`DocCx::send_midi`)
The patch's device by name, through the MIDI thread, which opens the output on first use and drops it on a failed send. A `midi_out` record while `log_midi_out` is on. An overridden kind is logged as not sent and goes nowhere.

## Devices
The MIDI thread lists every second (and when a virtual device is plugged); a changed list goes to the control thread, which logs each device that came or went (`device` records, a gone one `warn`), sends `midi_devices` to every connection and `Input::MidiOutputs` to each doc. A new workspace gets one patch per output listed, named after it (`docs.rs` `fresh_workspace`).

## The mac app
- Wire-level specs in `MidiSpec.swift`: `MidiByteMatch` (a byte field: blank or "any", 0 to 127, `>n`, `<n`), `MidiTriggerSpec`, `MidiControlsSpec`, `MidiCueSpec`, `MscCommand`, `MscFormat`; defaults match core's. `WorkspaceStore` keeps `midiDevices` (from `list_midi_devices` and every `midi_devices` push), `setMidiCapture` and the `midiCaptured` stream; Show Mode ends a capture first.
- Settings: MIDI > MIDI Outputs (`MidiSettingsPane` `.outputs`): New Patch (Command-N) takes the first output no patch sends to yet (all patched: the first), named after it. Each row a handle (`MidiPatchGrip`: drag moves, Option at let-go copies, Q1560), a one-line name, device pop-up (no device, the outputs listed, a kept device that is not present, Q1561) and the red missing mark.
  - Removing a patch a MIDI cue sends through is refused in words naming the patch and the first such cue; a later change to the patches clears the line.
- Settings, Controls > MIDI (`.controls`): channel, MSC with its device ID (0 to 126), the musical box and one row per control action (command, byte 1, byte 2, Capture; Playhead Previous/Next Sequence among them). A captured message on another channel than the one listened on leaves the row waiting and says so. Edits made before the engine answers the last build on it (`sentControls`).
- Inspector: the MIDI cue's Settings tab (`MidiCuePanel`, InspectorMidi.swift: patch pop-up with Edit Patches and a new patch for a listed device, message type, Send Now through `preview`, the voice, MSC and SysEx fields, the engine's problem for the cue under them). A refused number, or an MSC cue number, list or path core would refuse (`MscField`), leaves the field as the cue holds it and says why.
  - The Triggers tab's MIDI row (`MidiTriggerRow`) is sent with the other triggers, since `triggers` is replaced whole. A Capture belongs to the cues it started on and ends when the inspector shows another cue or a cue list; its button keeps one width while it reads Waiting….
- Override controls: six MIDI switches (voice, MSC, SysEx; in and out) sent with the network and timecode ones; an overridden MIDI cue kind carries the red mark in the list, and the footer says so for an output or an input override. The log window's MIDI in and out ticks are the `log_midi_in`/`log_midi_out` switches.

## Tests
- Core: `tests/midi.rs` (bytes, matching, framing, SysEx, validation per path, save and load) and `tests/cue_engine/midi.rs` (sends, broken cues, device loss, fade timing on the virtual clock).
- Engine: `tests/control/midi.rs` drives the real control loop with `VirtualMidi`: one test per issue flow the engine owns, the flood bound, unplug and replug of inputs and outputs.
- App: `MidiTests.swift` (real engine, virtual devices through the protocol), one test per app flow, and `MidiSpecTests` for the specs. Scenarios `mac/scenarios/midi-*.json` (the runner's `midi` step plugs, unplugs and plays).
