# Network input off (PB-10)

Two engine-wide switches, `set_network_input_overrides` and `/overrides/network{External,Local}Input...`: OSC and plain text from other devices, and from this computer. Contract: `docs/protocol.md`; user reference: `docs/osc.md`. Code: `osc/input_off.rs`, `net/own_addresses.rs`, `osc/dispatch.rs` (`heard_with_input_off`).

## Must not break
- **What stops a show or turns input on again is always heard**: `/stop`, `/hardStop`, `/panic`, `/panicInTime`, a custom address of Panic All, `/connect` (a lapsed session could do neither) and the `/overrides` addresses, by the rights they always need. A new address is held back unless it is added to `heard_with_input_off`.
- **The check costs the control thread nothing.** The actor reads one published word (`OscConfig::overrides_off`) for each event and `Osc` judges each message by it: no lock, no question asked. A held-back message is answered within the reply budget and posts nothing but its log row.
- Judged one message at a time, when its turn comes, the sets before it in its packet counted (`note_overrides`). What is held back is never made up for.
- The app's link, guests, MIDI, timecode and hotkeys never pass here.

## Who is this computer
- By the sender's address only (`OwnCopy::holds`): loopback, or one of the computer's own, IPv4 in IPv6 included. The output switches use the same for where a message goes (`references/network-cue.md`).
- `OwnAddresses` reads the system's list (`if-addrs`) every second on a thread of its own, since the call can block; each listener keeps a copy, renewed at the next message after a change. A read that fails keeps the last list. A message from an address the computer has had for less than a second may still count as another device's.

## In the control loop
- `Inbox::Osc` and `Inbox::OscHere` carry their sender's switch. A message in line behind the one that turns input off is refused there with the same words (`INPUT_OFF`). A stop, pause or release sent while input was on is done: its sound may be silent already.
- No stop of a cue is hushed ahead (`hush_waiting`) while its input is off, nor behind an `/overrides` message that waits (`unsettles`).

## What tells of it
- The sender gets an `error` whose `warning` is `INPUT_OFF`. The log has a `warn` line for a sender's first message, at most one a minute (`WARN_EVERY`), for at most 32 senders, more sharing a line, each listener counting its own; an `osc_in` row ends with a mark.
- Every workspace has a `network_input_off` notice while a switch is off. `status` has both, sent early on a change; a guest gets them too.
- Capture takes nothing with its sender's input off.

## Tests
`tests/net/session.rs` (one for each flow and the flood), `tests/net/osc.rs` (what waits in line), `tests/control/guests.rs`, `tests/control/multi_docs.rs`. `own_addresses.count_loopback_as_a_device` has a client on loopback stand for another device.
