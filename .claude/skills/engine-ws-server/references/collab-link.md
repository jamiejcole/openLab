# Collaboration link (`net/collab/`)

TLS 1.3 between two engines, by which a second computer joins a show. It admits a computer, says hello and keeps the link alive.
**No show message crosses it yet, and nothing in the engine starts it yet:** no code calls `Listener::new`, so no build opens the port.
Files: `keys.rs` (key pair, code, proofs), `wire.rs` (frames and messages), `link.rs` (TLS, joining side), `listener.rs` (show computer's side), `door.rs` (what strangers may cost it).

## Must not break
- **Off means no socket.** `Listener::new` opens nothing and starts no thread; `set(None)` closes the port first, then ends every link.
- **Nothing here can hold up the show.** The thread and runtime are its own; `set`, `state`, `new_code` and `let_go` return at once; the audio thread has no part in it.
- **A fault stays here.** A panic in one link's task ends that link; one in the thread itself shows a problem, and switching on starts a new thread.
- **No secret is printed.** `CollabCode`, `Proof`, `Identity` and `Link` have redacted `Debug`; errors and log lines never name a code. `HostState::code` holds the live code: for the local screen only, never for a link or the show log.
- **No cryptography of our own.** TLS is rustls; keys, PBKDF2 and HMAC are ring. Change a construction only for another published one.
- A code is tested and used up in one step under one lock (`Desk::redeem`).

## Who is who
- Each computer has one Ed25519 key pair, `<app-support>/openLab/collab.key` (PKCS#8), mode 0600 on Unix, tightened again if found open. On Windows it is in `%LOCALAPPDATA%\openLab`, which does not roam to other computers as `%APPDATA%` does; the user's profile protects it.
- A computer is known by the SHA-256 of its public key's `SubjectPublicKeyInfo` (core's `CollabKey`); that is what either side pins, settings keep and the app is shown.
- TLS carries bare public keys (RFC 7250) both ways: no certificates, no authority, no session resumption, ALPN `openlab-collab/1`.
- Key file missing: a new key. Damaged: kept as `.corrupt`, a new key, and `HostState::problem` says so; computers that pinned the old key refuse this one until they join with a code again. Unreadable: sharing does not start and the file stays, as the key may be good.
- **First join:** a code of 10 characters (core's `CollabCode`, 50 bits), replaced when used, after 10 minutes or by `new_code`. Both sides stretch it (PBKDF2-HMAC-SHA-256, 600 000 rounds).
- A proof is HMAC-SHA-256 under that key over a side label, the session's `tls-exporter` binding (RFC 9266) and both public keys. The keys are named because the TLS 1.3 exporter does not cover the joining side's.
- The joining side proves first; the show computer answers with its own proof, and without a right one the joining side believes nothing and pins nothing.
- **Later joins:** the joining side pins the show computer's key (checked inside TLS, before it sends anything) and the show computer asks `People::admission` about the other's: known with View, known without (`Refusal::NoAccess`) or not known (`CodeNeeded`).
- Why the rounds: an impostor at the show computer's address gets one proof to test guesses against offline while the code lives. Without stretching, a few hundred graphics cards search 50 bits in those 10 minutes; with it they need years.

## Limits
- 10 s from accept to the answered hello, in total. Before that at most 16 KiB from a peer; a frame is at most 1 KiB, refused from its length alone.
- **At the door** (`door.rs`), before anybody is known: 48 connections in all, 24 per IPv6 /64, 8 per address. A full door sends away an old silent one, never the newcomer: the oldest of the same address, else of the stranger's address with the most. Addresses a known computer has joined from (since the listener was made) keep their places.
- Handshakes begun: per address 8 at once then 1 a second, per IPv6 /64 12 then 5, all strangers together 20 then 20. A known computer's address has its own allowance and is outside the last two.
- Connections are taken from the system 32 at a time with 5 ms between, from a queue of 1024 (a Mac allows 128). Measured on Linux with 600 sockets of one address connecting without end: a known computer joins in 0.13 s at most and the thread takes 7 % of a core (85 % with no pause). With a queue of 128 a join there took up to about 1 s, as a connection that finds it full is tried again a second later.
- Wrong codes: OSC's `Lockouts` (an instance of its own): 5 per address lock it out for 30 s, 25 a minute from one IPv6 /64 stop that network, 50 a minute in all stop every try. A locked-out try is refused unread. Known computers are not affected.
- 16 links. A computer that joins again replaces its own link (`Bye::Replaced`), at most once a second.
- Host pings every 10 s with its monotonic clock; a link leaving 30 s of them unanswered ends. A `pong` counts once and only for a ping sent; anything else out of turn ends the link.
- Refusals are logged at most every 10 s with a count. A port in use or an unreadable key is logged once, shown in `HostState::problem` and tried again every 5 s.
- One socket for IPv6 and IPv4 (IPv4 alone where IPv6 is off). Addresses count whole; a /64, which a whole LAN shares, has the wider limits above.

## For the code that joins this to the engine
- Show computer: `ListenerConfig::new(key_file, name, people, inbox, changed)`, `Listener::new`, `set(Option<port>)`, `state()` after each `changed`, `code_expires_in()`, `new_code()`, `let_go(&key, why)`, `stop()`.
- `People` (`admission`, `remember`) is the list in the machine's settings (core `settings.rs`, `CollabSettings::guests`). To forget someone or take View away, change the list first, then `let_go`.
- The port is core's `COLLAB_PORT`. Off by default is the caller's: core's `is_shared` says whether an open show is shared.
- Joining side: `Identity::load_or_make` (disk), `connect(address, port, identity, credential, hello, limit)`, then `Joined::follow` until `Ended`. `Lost` and `Silent` may be retried with `Credential::Known(host.key)`, `Bye` may not. `leave` says goodbye.
- `stop` waits up to `STOP_WAIT` (2 s). `Control::shutdown` runs it beside the final recovery writes, so it is not added to `EXIT_DEADLINE`: that would pass the 25 s after which the app kills the engine.
- The control loop's side (`control/guests/link.rs`: `People`, `HostLink`, `GuestDoor::listener_config`): skill `engine-control`, "Guests".

## Known limits of the design
- Somebody with ten IPv4 addresses can keep new computers out by guessing without pause, never known ones. A flood from about twenty addresses (or one IPv6 network, for IPv6) can use up the strangers' handshakes: it delays new computers, and known ones at an address they have not joined from since the listener was made. It never ends a link that is up.
- Anyone who can reach the port learns this computer's public key and openLab version.
- A copied `collab.key` is that computer until it is removed on the show computer.

## Tests
Unit tests sit in the modules (`listener.rs` runs both sides over loopback, with an impostor and hostile peers). The fuzz body `fuzz/src/collab_input.rs` (target `collab`, seeds `fuzz/collab-seeds`) runs on stable in `tests/fuzz_protocol.rs`.
