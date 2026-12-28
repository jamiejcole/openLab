# Network cue sending and the output override (CT-30, PB-10, NFR-07)

Core decides what the cue does; the binary (`engine/crates/engine/src/control/netout/`) delivers. Wire/stored shape of the cue and patches: `docs/protocol.md`, `docs/file-format.md`. Cue-engine side (action timing, broken-cue state): skill `cue-engine`.

## Must not break
- **A Network cue is never broken for an unresolved host name, an unreachable destination, or a destination nobody listens on** (as in QLab 5, manual pp. 371-372, which breaks it only for no patch, an incomplete patch and a missing or invalid message). Never add a "host unresolved" problem. A failed send is a warning, never cue state.
- No socket I/O, name look-up or wait on the control thread or audio thread. A slow, dead or hung destination delays only its own messages.
- **No probing**: no ping, no connect check, no periodic test of a destination. UDP cannot tell if anyone listens; a TCP connect would open connections to the show's devices unasked. Only name resolution runs ahead of time, and IP literals are never looked up.
- A cue fired seconds late on stage is worse than none: a message older than 1 s in its queue is dropped.
- The cue is complete once handed over; delivery failure never changes its state.
- A cue with a duration sends at most 120 messages a second (`MAX_SEND_RATE`), and a tick that comes late sends only the last message it missed, never the burst. Its send problems are reported at most once a second per cue. So are a 2D fade's with no duration: the live fade preview sends it at its rate as its path is dragged.

## Cue semantics
- No duration: when its action starts it emits `Action::SendNetwork { cue, at, destination, message }` and completes at once; pre-wait, post-wait and continue modes behave as for a Memo. A 1D or 2D fade with no duration sends its end values.
- What it sends is its patch's to say (`NetworkPatch.message`, `Workspace::network_message_type`): OSC, or on a text or hex patch the bytes of `NetworkSend.text` (core `network_text.rs`: `text_bytes`, `hex_bytes`). `NetworkSend::single_message` is the one function that turns patch type and cue into a `NetworkMessage` or a problem; the broken check, GO and Send now use it.
- **A text or hex cue is instant**, whatever duration, fade and rate are stored for an OSC patch. So no reader takes `send.duration` by itself: core asks `length(on)`, `is_timed(on)`, `loops(on)`, the Windows app `cues::message_type`, the Mac its own copy.
- The message is made when it is due, from the form the run started with: a patch whose type changes while an OSC cue sends over its duration does not turn the rest into text.
- With a duration (`NetworkSend`, core `network_send.rs`; QLab 5 manual pp. 366-369): its action lasts that long and the cue runs with a countdown, like a Wait. Message `k` is due at `round(k * rate / fps)` samples after the action start, `k = 0..=ceil(duration * fps)`, the last capped at the end, so the first goes on GO and the last on the end.
- Each message is a deadline of the run (`Run.net`, `cue_engine/send.rs`), carried out by `advance` up to the horizon like any other and not counted against its step guard. Pause freezes it (no deadline while paused), resume carries on with the next message, stop, hard stop and panic send no more. A tick that comes late skips the messages it missed but the last.
- `fade_type` `none` resends the message. `fade_1d` replaces each `#v#`, in the address and in string arguments, by the value at that message's share of the duration on `fade_curve` (a rising shape, linear or custom; straight by default), from `fade_from` to `fade_to`; the last message carries the end value.
- `fade_2d` replaces each `#x#` and `#y#` by the point that share of the way along `path` by its length (`NetworkPath`, core `fade_path.rs`: a Fade's path without its axes and merge, followed by the same `PathTrack`), relative to nothing. No From, To or curve. Fewer than two points (a new path has none): `path_too_short`.
- A looping path with a duration (`NetworkSend::loops`): the action has no end, `NetRun` has no last message, and it goes round until stopped. On the sample a time round ends it sends the path's end, as a Fade's loop does.
- The curve's points are drawn in From/To values, so a `kind_fields` edit of `fade_from` or `fade_to` without `fade_curve` drops them (`merge_kind_fields`), whoever sends it.
- A string argument that is only the token becomes a float or (with `number_type` `integers`, rounded and kept within i32) an int argument; a token inside text becomes the number's digits (`{:.6}` for floats). The cue reads its fields when it starts; an edit while it runs is sent from its next start.
- Its duration is `/cue/{number}/duration` (read and written) and the inspector's Duration; a positive duration on a cue with none makes it resend (`fade_type` stays `none`).
- `at` is the sample the action started on. OSC is not sample accurate: the binary sends when `at` enters its lookahead window (up to one device block early) or at once if late.
- Only an armed cue without problems emits `SendNetwork`. Disarmed: skipped like any disarmed cue. Broken: skipped for its problems.
- **Send now** (inspector Send button, Preview Selected): `Input::Preview` on a Network cue emits one `SendNetwork { at: now }` (a timed cue's first message, an untimed fade's end values) and nothing else: no preview state, no `PreviewChanged`, no cue state, playhead or continue, never `already_previewing`. Problems: `CueBroken` warning, nothing sent. Disarmed: `PreviewIgnored { reason: disarmed }`.
- Per destination, messages leave in the order the cues fired.

## Problems found before GO (from the model, by core)
`network_patch_missing`, `network_host_invalid { reason }` (empty host, neither an IP nor a valid host name, digits-and-dots that are not an IPv4 address, port 0; IPv4, IPv6 with or without brackets, or a name), `network_message_invalid { reason }` (also a fade whose message lacks `#v#`, or `#x#` and `#y#`, `path_too_short` for a 2D fade with fewer than two points, and a message that its values would take past the limits: each token is counted at 18 characters, a token-only argument as a float).

On a text or hex patch only `network_text_invalid { problem }` (`NetworkTextProblem`): nothing typed, a character that is not ASCII, not a hex digit, an odd digit, or over `MAX_RAW_MESSAGE_BYTES` (8192). Never a character quietly replaced; the text is kept as typed.

Message limits, so one message is one datagram on every platform (macOS default limit 9216); invalid is a cue problem, never a panic:
- Address starts with `/`, printable ASCII, no spaces, at most 512 bytes. `* ? [ ] { }` are allowed and sent as written.
- At most 32 arguments: `int` (32 bit), `float` (32 bit, finite), `string` (at most 4096 bytes, no NUL), `bool` (`T`/`F`).
- Encoded message at most 8192 bytes.
Text: ASCII as typed, a line break one LF, nothing added (Q2090, Q2091). Hex: the SysEx reader's pairs (`hex_pairs`), any byte (Q2092).

## Sending
- The control thread encodes (`osc::encode_message`, the encoder the listener uses) and hands the message to a **worker thread per destination** through a bounded queue (`LINK_QUEUE` = 1024: one GO may send a desk hundreds of messages before its worker has started). Workers start on first use, at most `MAX_LINKS` (64); an idle sender is dropped to make room; a worker ends when its destination changes or the engine stops.
- UDP: one datagram per message, from one socket per address family (a receiver sees one stable source port). TCP: OSC 1.1 SLIP frame (END at both ends), a new connection per message, closed after it, 2 s connect/send timeout. Text and hex are never framed. Length-prefixed OSC 1.0 is not offered (our reading of what a QLab TCP patch sends; unconfirmed).
- **Text and hex on TCP get a new connection per message too** (Q2093), but it is not closed straight after the write: with a greeting unread that sends a reset, which can take the command with it. Our sending end is closed, and the connection waits (`netout/drain.rs`, `Drains`, in the transport all docs share) until the device closes its own, what comes read and thrown away.
  - Never keep a connection for the next message: a device that closes after each command loses what was sent before that close, and nothing tells.
  - The destination's worker looks at its waiting connections without blocking, after each message and every `DRAIN_POLL` (20 ms) while idle, so they hold up no message, destination or close. A worker that ends looks after its own first, on its thread; the engine quitting does not wait for them.
  - Bounds: `DRAIN_TIME` (2 s) and `DRAIN_BYTES` (256 KiB) a connection, `MAX_DRAINS_EACH` (16) a destination, `MAX_DRAINS` (64) in all; one more closes the oldest. Only a device that first sends something after that can still lose its message, unseen.
  - A connect or write that fails is a failed send of its cue; a reset after the write is not told, as a device that has read the command may send one.
- Age: a message waiting more than `MAX_MESSAGE_AGE_MS` (1 s, transport monotonic clock) is dropped with "destination too late". A full queue refuses the new message; those already in it keep their turn. A failed send (no route, refused, TCP timeout) returns as `Inbox::Net(NetAnswer::SendFailed)`. Both become a runtime `notice` warning `network_send_failed` for the cue plus a show-log line.
- For an OSC cue with a duration or a 2D fade those are reported at most once a second (`NetOut::report`, by cue, at most 256 cues remembered), the next one saying how many were not reported.
- The sender uses the addresses the last look-up found, **IPv4 first** (on macOS `localhost` can resolve to `::1` first and an IPv4-bound receiver would never see the datagram). No resolver call per message.

## Name look-ups
- Names are resolved ahead so sending is cheap: on workspace open and when patches change, `NetOut::sync` starts a look-up (`getaddrinfo` only, on a short-lived thread) that fills that sender's address cache. Nothing is reported to the cue engine.
- Bounds: at most `MAX_LOOKUPS` (8) threads alive engine-wide across all docs (`LookupThreads`; a look-up holds its slot until its doc takes the answer; timed-out and forgotten ones count until they answer), one per name in a doc, `MAX_TRACKED` (256) names followed. If hung threads fill every slot one log line says so and sends resolve the name themselves.
- A send to a name with an empty cache resolves it itself **on the destination's worker**. A name that resolves at open but not at GO is a send failure (warning), not a stall.
- Failed look-up: logged once per run of failures, retried every `RETRY_AFTER` (10 s); a look-up unanswered after 20 s counts as failed (its thread is not waited for).
- Resolved name: re-looked up every `REFRESH_AFTER` (60 s) so a changed address (DHCP, rebooted console) is followed. A refresh that fails keeps the last-known addresses (one log line per failure streak, retried every 10 s). A failed **TCP** send clears that destination's addresses and looks up at once; a failed UDP send proves nothing about the address.
- These timers run on **sample time**, which stands still during an audio outage; retries resume once audio is back.
- Each sender holds its own address snapshot, so a replaced sender's old worker never sees the new destination's.

## Show log
While the workspace's `log_osc_out` setting is on (the Logs page's OSC sent tick; off in a new workspace, as in QLab), a message handed to its destination's worker is one `osc_out` show-log record (address, arguments, or a text escaped or its bytes as hex pairs, cut at `MAX_LOG_TEXT_CHARS`, `to <patch>`; a `/connect`'s arguments hidden), limited to 50 per patch per 10 s. A message the override holds back or a refused one is not (the override has its own info line, a refusal its warning).

## Output override (PB-10)
- The timecode input override is a separate request (`set_timecode_input_override`, skill `engine-control`).
- Each override switch has OSC addresses (`OverrideSwitch`, docs/osc.md): read with View, set and toggle with Control, per workspace reached, engine-wide effect. Control publishes the off switches to `OscConfig::overrides_off`, which reads and toggles use; a toggle sends the opposite value, so fanned out to several workspaces it flips once. No reply to a set, no update message.
- A read or toggle also counts the sets before it that control has not applied (same packet: the `Osc` layer, after a message has reached every workspace; later ones: the actor's `overrides_waiting`). The change warnings are limited to 50 per 10 s (`Engine::log_override`).
- The two input switches (`NetworkExternalInput`, `NetworkLocalInput`): `references/input-off.md`.
- `Request::SetOutputOverrides { network_disabled, network, timecode_disabled }` sets engine-wide flags (the last is the Timecode output override, which mutes a Timecode voice's gain through the mixer without stopping it: `Voices::set_timecode_muted`, followed per doc at each tick); the network ones, to other devices and to this computer, are one atomic word shared by every doc's `NetOut` and send threads (`OutputSwitches`), settable through any doc.
  How the fields combine: `NetworkOutputOverrides::asked`, `docs/protocol.md`. In memory only: not in a show file, machine setting or undo step; a restarted engine starts with output on.
- **With one kind off the worker decides** (`Gate::pass`, `control/netout/send.rs`), as only there is the address known: a literal, the addresses found, or a look-up on the worker. It reads the switches after that and cuts the list at the first address held back, so no message falls through to a later one. The control thread never waits for a look-up.
  - Which address is this computer is `OwnCopy::holds` (`net/own_addresses.rs`, `references/input-off.md`), the one rule; there is no second copy. Broadcast and multicast are other devices.
  - A message held back is an answer to control (`NetAnswer::HeldBack`): an info line, at the pace of a failure's. A name nobody can look up fails as ever.
  - With both on the worker hands the message to the transport untouched.
- **The mark**: `DocCx::follow_held_back` (each tick; one comparison while all is on) lists the patches known to be held back in `document.network_held_back`, by `NetOut::held_back`: the first address, or for a name not found yet only with both off. Its copy of the own addresses is taken with `try_lock`.
- **Replies, updates and events** obey the switch of the remote's address (`Osc::is_output_off`), judged before anything is built, counted or paced, so nothing waits to come in a burst: `Osc::push_reply`, `fan_out`, `tell_events`, and a heavy query is not even queued. Only the answer to an `/overrides` word is always sent (`is_override_word`). The actor takes the switches and addresses anew before each (`follow_switches`).
- With both off, `SendNetwork` is received and dropped (info log, at most once a second for a cue with a duration or a 2D fade; nothing queued): Network cues still run, complete and continue. Turning it on also drops what is queued (the sender checks before each send); only a message already being sent goes out.
- `network_output_disabled` (both kinds), one field for each kind and `timecode_output_disabled` are in every `status` message and a change sends one early (`docs/protocol.md`). The UI must show it plainly.

## Interface
- A network patch may name the interface its messages leave by (`NetworkPatch.interface`, the system's name: `en0`, or on Windows the adapter's name as Windows shows it; absent: the system routes; QLab 5's per-patch Interface column). It is part of the sender's `Destination`, so changing it replaces the sender and the next message leaves by the new one.
  The name is checked on every path that sets it (`interface_problem`: 1 to 256 characters, no control character; commands refuse, load warns `InvalidName` and keeps it).
- **A message never leaves by another interface than the one named.** One the computer lacks or cannot use is a failed send (`network_send_failed` naming it, on the cue), never a broken cue or a stall: the computer's interfaces are not known when the file loads.
- `control/netout/interface.rs` makes the sockets. macOS: `IP_BOUND_IF` by index (`if_nametoindex`). Linux: `SO_BINDTODEVICE` (a name over 15 bytes or empty is refused first: the kernel would cut it short, or unbind). Windows: `IP_UNICAST_IF` (IPv6: `IPV6_UNICAST_IF`), `IP_MULTICAST_IF`.
  It also binds to the adapter's IPv4 address (the one on the destination's subnet, else its first), which covers limited broadcast and stops the system sending by another. UDP sockets may send to broadcast addresses.
- Windows finds the adapter by name as messages are sent (crate `openlab-adapters`, one list for engine and app), so one that goes away fails sends and one that comes back, under any number or address, is used again.
  Sender threads share one reading of the list: at most one in 500 ms, a failed send or a missing adapter included, and never under their lock.
  Past that age they wait for the read under way, until it is 500 ms old; then, or if it hangs, they use the last list.
- A failed UDP send by an interface drops its socket and is tried once more on a new one by the same name, on every system.
- UDP sockets are kept per family and route (`MAX_UDP_SOCKETS`) so the source port stays one.
